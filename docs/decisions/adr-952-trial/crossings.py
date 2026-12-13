import numpy as np, sys
D="/tmp/claude-1000/s/065791788727/scratchpad/crossings"
pts=[];vis=[];sid=[]
for i in (0,1):
    p=np.fromfile(f"{D}/pos{i}.bin",np.float32).reshape(-1,3)
    v=np.fromfile(f"{D}/vis{i}.bin",np.float32).reshape(-1,4)
    s=np.fromfile(f"{D}/strand{i}.bin",np.float32)
    pts.append(0.5*(p[0::2]+p[1::2])); vis.append(v[0::2]); sid.append(s[0::2])
pts=np.concatenate(pts).astype(np.float64); vis=np.concatenate(vis); sid=np.concatenate(sid)
same=sid[1:]==sid[:-1]
a=pts[:-1][same]; b=pts[1:][same]
print("points",len(pts),"segments",len(a),"segment length mm median",np.median(np.linalg.norm(b-a,axis=1))*1000)
# where each segment's width: root 90um tip 40um: use the mean 65um (the bake takes the mean width)
width=float(sys.argv[2]) if len(sys.argv)>2 else 65e-6
key_pos=np.array([1.0,2.5,1.65]); key_aim=np.array([0.5702,1.9412,0.9408])
L=key_pos-key_aim; L/=np.linalg.norm(L)
if sys.argv[1:2]==["top"]: L=np.array([0,1.0,0])
# frame across L
u=np.cross(L,[0,0,1.0]); u/=np.linalg.norm(u); w=np.cross(L,u)
mid=0.5*(a+b); d=b-a
along=mid@L
m2=np.stack([mid@u,mid@w],1)
len2=np.linalg.norm(np.stack([d@u,d@w],1),axis=1)
R=0.001
cell=0.006
a2=np.stack([a@u,a@w],1); b2=np.stack([b@u,b@w],1)
alongA=a@L; alongB=b@L
keys=np.floor(m2/cell).astype(np.int64)
order=np.lexsort((keys[:,1],keys[:,0])); ks=keys[order]
uniq,start=np.unique(ks,axis=0,return_index=True)
ends=list(start[1:])+[len(ks)]
bins={(int(kx),int(ky)):order[s0:e0] for (kx,ky),s0,e0 in zip(uniq,start,ends)}
rng=np.random.default_rng(1)
sample=rng.choice(len(pts),4000,replace=False)
true=[];baked=[]
for i in sample:
    p=pts[i]; p2=np.array([p@u,p@w]); pa=p@L
    kx,ky=np.floor(p2/cell).astype(int)
    cand=np.concatenate([bins.get((kx+dx,ky+dy),np.empty(0,np.int64)) for dx in (-2,-1,0,1,2) for dy in (-2,-1,0,1,2)])
    total=0.0
    if len(cand):
        A=a2[cand]-p2; B=b2[cand]-p2; Dv=B-A
        qa=(Dv*Dv).sum(1); qb=2*(A*Dv).sum(1); qc=(A*A).sum(1)-R*R
        disc=qb*qb-4*qa*qc
        ok=(disc>0)&(qa>1e-14)
        sq=np.sqrt(np.where(ok,disc,0)); qa_=np.where(ok,qa,1)
        t0=np.clip((-qb-sq)/(2*qa_),0,1); t1=np.clip((-qb+sq)/(2*qa_),0,1)
        inside=np.where(ok,(t1-t0)*np.sqrt(qa),0)
        tm=0.5*(t0+t1)
        al=alongA[cand]+(alongB[cand]-alongA[cand])*tm
        keep=(inside>0)&(al>pa+0.0005)
        total=inside[keep].sum()*width/(np.pi*R*R)
    true.append(total)
    v=vis[i]; baked.append(max(0.0,v[0]+v[1:]@L))
true=np.array(true); baked=np.array(baked)
print("direction",np.round(L,3))
for lo,hi in [(0,0.5),(0.5,2),(2,5),(5,15),(15,1e9)]:
    m=(true>=lo)&(true<hi)
    if m.sum(): print(f"true {lo:>4}-{hi:<6} n={m.sum():5d} true mean {true[m].mean():6.2f}  bake mean {baked[m].mean():6.2f}  bake/true {baked[m].mean()/max(true[m].mean(),1e-3):6.2f}")
print("all: true mean",true.mean().round(2),"bake mean",baked.mean().round(2), "corr",np.corrcoef(true,baked)[0,1].round(2))
