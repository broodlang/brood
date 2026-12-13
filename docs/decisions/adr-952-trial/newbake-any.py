import numpy as np, time, sys
import os; D=os.environ["BAKE_DIR"]
VOX=0.002; RAYS=32; REACH=0.08; FIBRE=float(sys.argv[1]) if len(sys.argv)>1 else 65e-6
parts=[]
allp=[];sids=[]
for i in (0,1):
    p=np.fromfile(f"{D}/pos{i}.bin",np.float32).reshape(-1,3); s=np.fromfile(f"{D}/strand{i}.bin",np.float32)
    parts.append(len(p)); allp.append(0.5*(p[0::2]+p[1::2])); sids.append(s[0::2])
pts=np.concatenate(allp).astype(np.float64); sid=np.concatenate(sids)
same=sid[1:]==sid[:-1]; a=pts[:-1][same]; b=pts[1:][same]
low=pts.min(0)-REACH; high=pts.max(0)+REACH
shape=(np.ceil((high-low)/VOX).astype(int)+1)
grid=np.zeros(shape,np.float32)
# each segment's length spread along it: sample segments at 1 mm
lengths=np.linalg.norm(b-a,axis=1); pieces=np.maximum(1,np.ceil(lengths/0.001).astype(int))
rep=np.repeat(np.arange(len(a)),pieces); frac=(np.concatenate([ (np.arange(n)+0.5)/n for n in [1]]) if False else None)
offs=np.concatenate([(np.arange(n)+0.5)/n for n in np.unique(pieces)])  # placeholder
# simpler: per piece index within its segment
start=np.cumsum(pieces)-pieces; k=np.arange(rep.size)-np.repeat(start,pieces)
t=(k+0.5)/np.repeat(pieces,pieces)
at=a[rep]+(b-a)[rep]*t[:,None]; plen=(lengths/pieces)[rep]
cells=np.floor((at-low)/VOX).astype(int)
np.add.at(grid,(cells[:,0],cells[:,1],cells[:,2]),plen.astype(np.float32))
grid*=FIBRE/VOX**3
n=RAYS; idx=np.arange(n)+0.5; pol=np.arccos(1-2*idx/n); turn=np.pi*(1+5**0.5)*idx
dirs=np.stack([np.cos(turn)*np.sin(pol),np.sin(turn)*np.sin(pol),np.cos(pol)],1)
steps=int(REACH/VOX)
T1=np.zeros(len(pts)); T4=np.zeros(len(pts)); counts_out=None
t0=time.time()
P=pts.astype(np.float32); lowf=low.astype(np.float32); shp=shape-1
for r,d in enumerate(dirs):
    total=np.zeros(len(pts),np.float32)
    for st in range(1,steps+1):
        c=np.floor((P+d.astype(np.float32)*(st*VOX)-lowf)/VOX).astype(np.int32)
        np.clip(c,0,shp,out=c)
        total+=grid[c[:,0],c[:,1],c[:,2]]*VOX
    T1+=np.exp(-total); T4+=np.exp(-0.25*total)
    if r==0: print("ray time",round(time.time()-t0,1),flush=True)
T1/=n; T4/=n
print("T1 mean",T1.mean().round(3),"T4 mean",T4.mean().round(3))
np.save(D+"/newbake_T.npy",np.stack([T1,T4],1).astype(np.float32))
# check against the true sample
samp=None
# write vertex bytes, two vertices a point, per part
out=np.zeros((len(pts),4),np.float32); out[:,0]=T1; out[:,1]=T4
o=0
for i,m in enumerate(parts):
    pp=m//2; np.repeat(out[o:o+pp],2,axis=0).tofile(f"{D}/newvis{i}.bin"); o+=pp
