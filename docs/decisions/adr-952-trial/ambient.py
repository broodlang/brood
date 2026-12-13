import numpy as np
exec(open("crossings.py").read().split("key_pos=")[0])  # loads pts, vis, a, b, width
R=0.001; cell=0.006
rng=np.random.default_rng(2)
sample=rng.choice(len(pts),1500,replace=False)
# 26 directions over the sphere (Fibonacci)
n=26; i=np.arange(n)+0.5; phi=np.arccos(1-2*i/n); th=np.pi*(1+5**0.5)*i
dirs=np.stack([np.cos(th)*np.sin(phi),np.cos(phi),np.sin(th)*np.sin(phi)],1)
counts=np.zeros((len(sample),n))
for j,L in enumerate(dirs):
    u=np.cross(L,[0.3,0.2,0.9]); u/=np.linalg.norm(u); w=np.cross(L,u)
    a2=np.stack([a@u,a@w],1); b2=np.stack([b@u,b@w],1); m2=0.5*(a2+b2)
    alongA=a@L; alongB=b@L
    keys=np.floor(m2/cell).astype(np.int64)
    order=np.lexsort((keys[:,1],keys[:,0])); ks=keys[order]
    uniq,start=np.unique(ks,axis=0,return_index=True); ends=list(start[1:])+[len(ks)]
    bins={(int(x),int(y)):order[s0:e0] for (x,y),s0,e0 in zip(uniq,start,ends)}
    for r,i0 in enumerate(sample):
        p=pts[i0]; p2=np.array([p@u,p@w]); pa=p@L
        kx,ky=np.floor(p2/cell).astype(int)
        cand=np.concatenate([bins.get((kx+dx,ky+dy),np.empty(0,np.int64)) for dx in (-2,-1,0,1,2) for dy in (-2,-1,0,1,2)])
        if not len(cand): continue
        A=a2[cand]-p2; B=b2[cand]-p2; Dv=B-A
        qa=(Dv*Dv).sum(1); qb=2*(A*Dv).sum(1); qc=(A*A).sum(1)-R*R
        disc=qb*qb-4*qa*qc; ok=(disc>0)&(qa>1e-14)
        sq=np.sqrt(np.where(ok,disc,0)); qa_=np.where(ok,qa,1)
        t0=np.clip((-qb-sq)/(2*qa_),0,1); t1=np.clip((-qb+sq)/(2*qa_),0,1)
        inside=np.where(ok,(t1-t0)*np.sqrt(qa),0); tm=0.5*(t0+t1)
        al=alongA[cand]+(alongB[cand]-alongA[cand])*tm
        keep=(inside>0)&(al>pa+0.0005)
        counts[r,j]=inside[keep].sum()*width/(np.pi*R*R)
np.save("ambient_counts.npy",counts); np.save("ambient_sample.npy",sample); np.save("ambient_dirs.npy",dirs)
V=vis[sample]
bake=np.maximum(0,V[:,:1]+V[:,1:]@dirs.T)
print("mean count: true",counts.mean().round(2),"bake",bake.mean().round(2),"bake a",V[:,0].mean().round(2))
for k in (1.0,0.3):
    true_T=np.exp(-k*counts).mean(1)
    of_mean=np.exp(-k*V[:,0])
    fit_T=np.exp(-k*bake).mean(1)
    open_share=(counts<0.5).mean(1)
    print(f"k {k}: sky T true {true_T.mean():.3f}  e^-k·a (shader) {of_mean.mean():.4f}  mean of e^-k·fit {fit_T.mean():.3f}  open+closed model {(open_share+(1-open_share)*np.exp(-k*np.where(counts>=0.5,counts,0).sum(1)/np.maximum((counts>=0.5).sum(1),1))).mean():.3f}")
    for lo,hi in [(0,0.2),(0.2,0.4),(0.4,1.01)]:
        m=(open_share>=lo)&(open_share<hi)
        if m.sum(): print(f"   open {lo}-{hi} n={m.sum()} true {true_T[m].mean():.3f} shader {of_mean[m].mean():.4f}")
