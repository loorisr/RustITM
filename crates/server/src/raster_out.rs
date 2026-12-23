//! Écriture des résultats raster : GeoTIFF float32 (EPSG:4326) et PNG coloré.

use std::io::Cursor;

use anyhow::{ensure, Result};
use rayon::prelude::*;
use tiff::encoder::compression::{CompressionAlgorithm, Deflate, DeflateLevel};
use tiff::encoder::TiffEncoder;
use tiff::tags::{CompressionMethod, PhotometricInterpretation, Predictor, SampleFormat, Tag};

use crate::coverage::Grid;

pub const NODATA: f32 = -9999.0;

/// Géoréférencement d'un raster lat/lon.
pub struct GeoRef {
    /// Coordonnées du coin nord-ouest (PixelIsArea) ou du centre du pixel (0,0) (PixelIsPoint)
    pub west: f64,
    pub north: f64,
    pub dlon: f64,
    pub dlat: f64,
    pub pixel_is_point: bool,
}

/// Lignes par bande : chaque bande est compressée à part, en parallèle.
const ROWS_PER_STRIP: usize = 64;

/// Compresse une bande : prédicteur flottant TIFF (octets regroupés par poids, du plus fort au
/// plus faible, puis différences le long de la ligne) et Deflate. `nodata` remplace les NaN.
fn encode_strip(rows: &[f32], width: usize, nodata: f32) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0u8; rows.len() * 4];
    for (row, out) in rows.chunks(width).zip(bytes.chunks_mut(width * 4)) {
        for (i, v) in row.iter().enumerate() {
            let v = if v.is_nan() { nodata } else { *v };
            for (plane, b) in v.to_be_bytes().into_iter().enumerate() {
                out[plane * width + i] = b;
            }
        }
        for i in (1..out.len()).rev() {
            out[i] = out[i].wrapping_sub(out[i - 1]);
        }
    }
    let mut strip = Vec::new();
    Deflate::with_level(DeflateLevel::Fast).write_to(&mut strip, &bytes)?;
    Ok(strip)
}

/// Encode un raster float32 en GeoTIFF (compression Deflate) avec les GeoKeys EPSG:4326. Les
/// NaN sont écrits comme `nodata`, s'il est donné.
pub fn geotiff_f32(
    width: u32,
    height: u32,
    data: &[f32],
    geo: &GeoRef,
    nodata: Option<f32>,
) -> Result<Vec<u8>> {
    let w = width as usize;
    ensure!(
        !data.is_empty() && data.len() == w * height as usize,
        "raster {width} × {height} : {} valeurs",
        data.len()
    );
    let strips = data
        .par_chunks(w * ROWS_PER_STRIP)
        .map(|rows| encode_strip(rows, w, nodata.unwrap_or(f32::NAN)))
        .collect::<std::io::Result<Vec<_>>>()?;

    let mut buf = Cursor::new(Vec::new());
    {
        let mut enc = TiffEncoder::new(&mut buf)?;
        let mut e = enc.image_directory()?;
        let mut offsets = Vec::with_capacity(strips.len());
        let mut sizes = Vec::with_capacity(strips.len());
        for s in &strips {
            offsets.push(u32::try_from(e.write_data(&s[..])?)?);
            sizes.push(u32::try_from(s.len())?);
        }
        e.write_tag(Tag::ImageWidth, width)?;
        e.write_tag(Tag::ImageLength, height)?;
        e.write_tag(Tag::BitsPerSample, 32u16)?;
        e.write_tag(Tag::SamplesPerPixel, 1u16)?;
        e.write_tag(Tag::SampleFormat, SampleFormat::IEEEFP.to_u16())?;
        e.write_tag(
            Tag::PhotometricInterpretation,
            PhotometricInterpretation::BlackIsZero.to_u16(),
        )?;
        e.write_tag(Tag::Compression, CompressionMethod::Deflate.to_u16())?;
        e.write_tag(Tag::Predictor, Predictor::FloatingPoint.to_u16())?;
        e.write_tag(Tag::RowsPerStrip, ROWS_PER_STRIP as u32)?;
        e.write_tag(Tag::StripOffsets, &offsets[..])?;
        e.write_tag(Tag::StripByteCounts, &sizes[..])?;
        e.write_tag(Tag::ModelPixelScaleTag, &[geo.dlon, geo.dlat, 0.0][..])?;
        e.write_tag(
            Tag::ModelTiepointTag,
            &[0.0, 0.0, 0.0, geo.west, geo.north, 0.0][..],
        )?;
        let raster_type: u16 = if geo.pixel_is_point { 2 } else { 1 };
        let keys: [u16; 16] = [
            1,
            1,
            0,
            3, // en-tête : version 1.1.0, 3 clés
            1024,
            0,
            1,
            2, // GTModelTypeGeoKey = Geographic
            1025,
            0,
            1,
            raster_type, // GTRasterTypeGeoKey
            2048,
            0,
            1,
            4326, // GeographicTypeGeoKey = WGS 84
        ];
        e.write_tag(Tag::GeoKeyDirectoryTag, &keys[..])?;
        if let Some(nd) = nodata {
            e.write_tag(Tag::GdalNodata, format!("{nd}").as_str())?;
        }
        e.finish()?;
    }
    Ok(buf.into_inner())
}

pub fn grid_geotiff(g: &Grid) -> Result<Vec<u8>> {
    let geo = GeoRef {
        west: g.west,
        north: g.north,
        dlon: g.dlon,
        dlat: g.dlat,
        pixel_is_point: false,
    };
    geotiff_f32(g.width as u32, g.height as u32, &g.data, &geo, Some(NODATA))
}

/// Pas de donnée dans [`grid_i16`].
pub const NODATA_I16: i16 = i16::MIN;

/// Valeurs brutes en float32 little-endian, NaN = pas de donnée.
pub fn grid_f32(g: &Grid) -> Vec<u8> {
    to_bytes(&g.data, f32::to_le_bytes)
}

/// Valeurs brutes en centièmes, int16 little-endian ([`NODATA_I16`] = pas de donnée) : deux
/// fois moins d'octets que [`grid_f32`], à 0,005 dB près.
pub fn grid_i16(g: &Grid) -> Vec<u8> {
    to_bytes(&g.data, |v| {
        // La conversion sature : le minimum reste réservé à l'absence de donnée.
        let q = ((v * 100.0).round() as i16).max(-i16::MAX);
        (if v.is_nan() { NODATA_I16 } else { q }).to_le_bytes()
    })
}

fn to_bytes<const N: usize>(data: &[f32], f: impl Fn(f32) -> [u8; N] + Sync) -> Vec<u8> {
    const CHUNK: usize = 1 << 14;
    let mut out = vec![0u8; data.len() * N];
    out.par_chunks_mut(CHUNK * N)
        .zip(data.par_chunks(CHUNK))
        .for_each(|(out, data)| {
            for (o, v) in out.chunks_exact_mut(N).zip(data) {
                o.copy_from_slice(&f(*v));
            }
        });
    out
}

/// Palette (de faible à fort signal).
const RAMP: [(f32, [u8; 3]); 6] = [
    (0.0, [48, 18, 59]),
    (0.2, [70, 107, 227]),
    (0.4, [40, 187, 236]),
    (0.6, [100, 253, 106]),
    (0.8, [249, 189, 37]),
    (1.0, [205, 32, 8]),
];

fn ramp(t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    for w in RAMP.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = (t - t0) / (t1 - t0);
            let mut out = [0u8; 3];
            for i in 0..3 {
                out[i] = (c0[i] as f32 + (c1[i] as f32 - c0[i] as f32) * f).round() as u8;
            }
            return out;
        }
    }
    RAMP[RAMP.len() - 1].1
}

/// PNG à palette : `strong`/`weak` = valeurs de la grandeur pour le haut et le bas de l'échelle.
/// Les pixels plus faibles que `weak` (ou sans donnée) sont transparents. 255 couleurs suffisent
/// (0,3 dB par nuance sur 80 dB) et l'image a quatre fois moins d'octets à compresser qu'en RGBA.
pub fn grid_png(g: &Grid, weak: f32, strong: f32, alpha: u8) -> Result<Vec<u8>> {
    const TOP: f32 = 254.0;
    // Indice 0 : transparent ; 1 à 255 : échelle de couleurs.
    let mut palette = vec![0u8; 3];
    let mut trns = vec![alpha; 256];
    trns[0] = 0;
    for i in 0..=TOP as u8 {
        palette.extend_from_slice(&ramp(f32::from(i) / TOP));
    }
    let scale = TOP / (strong - weak);
    let pixels = to_bytes(&g.data, |v| {
        let t = (v - weak) * scale;
        // NaN : comparaison fausse, donc transparent.
        [if t >= 0.0 {
            1 + (t.min(TOP) + 0.5) as u8
        } else {
            0
        }]
    });
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, g.width as u32, g.height as u32);
        enc.set_color(png::ColorType::Indexed);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_palette(palette);
        enc.set_trns(trns);
        enc.set_compression(png::Compression::Fast);
        let mut w = enc.write_header()?;
        w.write_image_data(&pixels)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geotiff_round_trip() {
        // 150 lignes : la dernière bande est incomplète
        let (w, h) = (37usize, 150usize);
        let data: Vec<f32> = (0..w * h)
            .map(|i| match i % 7 {
                0 => NODATA,
                _ => -120.0 + (i as f32).sin() * 40.0,
            })
            .collect();
        let geo = GeoRef {
            west: 5.0,
            north: 46.0,
            dlon: 0.001,
            dlat: 0.001,
            pixel_is_point: false,
        };
        let tif = geotiff_f32(w as u32, h as u32, &data, &geo, Some(NODATA)).unwrap();
        let mut dec = tiff::decoder::Decoder::new(Cursor::new(tif)).unwrap();
        assert_eq!(dec.dimensions().unwrap(), (w as u32, h as u32));
        match dec.read_image().unwrap() {
            tiff::decoder::DecodingResult::F32(v) => assert_eq!(v, data),
            _ => panic!("float32 attendu"),
        }
    }

    fn grid(data: Vec<f32>) -> Grid {
        Grid {
            width: data.len(),
            height: 1,
            west: 5.0,
            north: 46.0,
            dlon: 0.001,
            dlat: 0.001,
            data,
        }
    }

    #[test]
    fn png_palette() {
        let g = grid(vec![f32::NAN, -130.0, -120.0, -80.0, -40.0, 10.0]);
        let png = grid_png(&g, -120.0, -40.0, 200).unwrap();
        let mut dec = png::Decoder::new(Cursor::new(png));
        dec.set_transformations(png::Transformations::EXPAND);
        let mut r = dec.read_info().unwrap();
        let mut px = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut px).unwrap();
        let rgba = |t: f32| {
            let [r, g, b] = ramp(t);
            [r, g, b, 200]
        };
        let want = [[0; 4], [0; 4], rgba(0.0), rgba(0.5), rgba(1.0), rgba(1.0)];
        assert_eq!(px, want.concat());
        // Échelle inversée (affaiblissement) : les valeurs au-dessus de `weak` sont masquées.
        assert_ne!(png_first_alpha(&grid(vec![100.0])), 0);
        assert_eq!(png_first_alpha(&grid(vec![181.0])), 0);
    }

    fn png_first_alpha(g: &Grid) -> u8 {
        let png = grid_png(g, 180.0, 80.0, 255).unwrap();
        let mut dec = png::Decoder::new(Cursor::new(png));
        dec.set_transformations(png::Transformations::EXPAND);
        let mut r = dec.read_info().unwrap();
        let mut px = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut px).unwrap();
        px[3]
    }

    #[test]
    fn raw_formats() {
        let g = grid(vec![f32::NAN, -87.654, 0.0, 1e6, -1e6]);
        let i16s: Vec<i16> = grid_i16(&g)
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(i16s, [NODATA_I16, -8765, 0, i16::MAX, -i16::MAX]);
        let f32s = grid_f32(&g);
        assert_eq!(f32s.len(), 20);
        assert_eq!(f32s[4..8], (-87.654f32).to_le_bytes());
    }
}
