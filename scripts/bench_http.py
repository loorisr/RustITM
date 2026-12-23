# Compare le temps de réponse d'itm-api et de splat-API : carte de 100 km, mode rapide (N = 50).
# Usage : python3 scripts/bench_http.py <url itm-api> <url splat-API>
import gzip, http.client, json, sys, time, statistics as st
from urllib.parse import urlsplit
if len(sys.argv)!=3: sys.exit("usage : bench_http.py <url itm-api> <url splat-API>")
def conn(url):
    u=urlsplit(url)
    c=http.client.HTTPSConnection if u.scheme=="https" else http.client.HTTPConnection
    return c(u.netloc,timeout=300)
I,S=map(conn,sys.argv[1:])
LAT,LON=45.5646,5.9178
def rq(c,m,p,b=None):
    # Comme un navigateur : sans cet en-tête, le coût d'une éventuelle compression reste invisible.
    h={"content-type":"application/json","accept-encoding":"gzip, deflate, br"}
    c.request(m,p,json.dumps(b) if b else None,h)
    r=c.getresponse(); d=r.read()
    assert r.status<300,(p,r.status,d[:400])
    if r.getheader("content-encoding")=="gzip" and r.getheader("content-type","").startswith("application/json"): d=gzip.decompress(d)
    return r,d
def itm(fmt):
    b=dict(tx=dict(lat=LAT,lon=LON,height_m=30),rx_height_m=2,radius_km=100,frequency_mhz=145,
      eirp_dbm=50,output="rx_power",format=fmt,fast=50,interp="nearest",color_weak=-120)
    t=time.perf_counter(); r,d=rq(I,"POST","/v1/coverage",b); t=time.perf_counter()-t
    return t,len(d),r.getheader("x-coverage-stats"),r.getheader("x-bounds")
def splat():
    b=dict(lat=LAT,lon=LON,tx_height=30,tx_power=50,tx_gain=0,frequency_mhz=145,rx_height=2,rx_gain=0,
      signal_threshold=-120,radius=100000,situation_fraction=50,time_fraction=50,
      fast_delta_h_every_n_points=50,propagation_model=1,high_resolution=False,min_dbm=-120,max_dbm=-40)
    t=time.perf_counter(); id=json.loads(rq(S,"POST","/predict",b)[1])["task_id"]
    while True:
        s=json.loads(rq(S,"GET","/status/"+id)[1])
        if s["status"]=="completed": break
        assert s["status"]!="failed",s
        time.sleep(.02)
    c=time.perf_counter()-t
    _,d=rq(S,"GET","/result/"+id)
    return time.perf_counter()-t,len(d),f"calcul termine a {c:.3f}s",s
runs={"itm i16":lambda:itm("i16"),"itm f32":lambda:itm("f32"),"itm png":lambda:itm("png"),"itm geotiff":lambda:itm("geotiff"),"splat":splat}
res={k:[] for k in runs}
for i in range(9):  # le tir 0 (chauffe) ne compte pas
    for k,f in runs.items():
        r=f(); print(i,k,f"{r[0]:.3f}s",r[1],r[2],r[3] if i<2 else "",flush=True)
        if i: res[k].append(r[0])
for k,v in res.items(): print(f"{k:12} mediane {st.median(v):.3f} min {min(v):.3f} max {max(v):.3f}")
