import sys
from PIL import Image
import numpy as np
def lin(c): c=c/255.0; return np.where(c<=0.04045,c/12.92,((c+0.055)/1.055)**2.4)
base=sys.argv[1]; label=sys.argv[2]
t=np.asarray(Image.open(base+".trace.png").convert("RGB"),float); h,w,_=t.shape
g=np.asarray(Image.open(base+".gpu.png").convert("RGB").resize((w,h)),float)
for name,(r0,r1,c0,c1) in {"crown":(0.03,0.12,0.40,0.60),"left":(0.35,0.60,0.03,0.15),"right":(0.35,0.60,0.85,0.97),"low":(0.75,0.95,0.03,0.15),"cheek":(0.45,0.6,0.3,0.4)}.items():
    T=lin(t[int(r0*h):int(r1*h),int(c0*w):int(c1*w)]).reshape(-1,3).mean(0); G=lin(g[int(r0*h):int(r1*h),int(c0*w):int(c1*w)]).reshape(-1,3).mean(0)
    print(f"{label} {name:6s} trace {np.round(T*1000).astype(int)} gpu {np.round(G*1000).astype(int)} gpu/trace {np.round(G/np.maximum(T,1e-6),2)}")
