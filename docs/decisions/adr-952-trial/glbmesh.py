import json, struct, sys, numpy as np
def load(path):
    data=open(path,'rb').read()
    length=struct.unpack('<I',data[12:16])[0]; js=json.loads(data[20:20+length])
    off=20+length; blen=struct.unpack('<I',data[off:off+4])[0]; binary=data[off+8:off+8+blen]
    return js, binary
def accessor(js,binary,i):
    a=js['accessors'][i]; v=js['bufferViews'][a['bufferView']]
    comps={'SCALAR':1,'VEC2':2,'VEC3':3,'VEC4':4}[a['type']]
    dt={5126:np.float32,5125:np.uint32,5123:np.uint16,5121:np.uint8}[a['componentType']]
    start=v.get('byteOffset',0)+a.get('byteOffset',0); stride=v.get('byteStride',0)
    n=a['count']; size=np.dtype(dt).itemsize*comps
    if stride and stride!=size:
        raw=np.frombuffer(binary,np.uint8,count=stride*n,offset=start).reshape(n,stride)[:,:size].copy()
        return raw.view(dt).reshape(n,comps)
    return np.frombuffer(binary,dt,count=n*comps,offset=start).reshape(n,comps)
if __name__=="__main__":
    js,binary=load(sys.argv[1])
    for m in js['meshes']:
        for p in m['primitives']:
            pos=accessor(js,binary,p['attributes']['POSITION'])
            print(m['name'], len(pos), pos.min(0).round(3), pos.max(0).round(3))
    for n in js['nodes'][:40]:
        if 'mesh' in n: print('node',n.get('name'),n.get('translation'),n.get('rotation'),n.get('scale'))
