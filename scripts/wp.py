import mmap, os, tempfile, time, zlib, sys
def mapped(size,own=False):
    fd,path=tempfile.mkstemp(dir='.'); os.ftruncate(fd,size); os.unlink(path)
    class M(mmap.mmap): pass
    return fd,(M if own else mmap.mmap)(fd,size,access=mmap.ACCESS_WRITE)
p=b'x'*170
junk=[bytearray(1<<16) for _ in range(64)]
def cold():
    s=0
    for j in junk: j[::64]=bytes(1024)
def three(o,c):
    end=c+16+len(p); n=(end+7)&~7
    o[c+16:end]=p
    if n>end: o[end:n]=b"\0"*(n-end)
    o[c+4:c+12]=len(p).to_bytes(4,"little")+zlib.crc32(p).to_bytes(4,"little")
    o[c]=1
    return n
def one(o,c):
    end=c+16+len(p); n=(end+7)&~7
    o[c+4:n]=len(p).to_bytes(4,"little")+zlib.crc32(p).to_bytes(4,"little")+b"\0\0\0\0"+p+b"\0"*(n-end)
    o[c]=1
    return n
def nothing(o,c): return c+192
def pw(o,c):
    end=c+16+len(p); n=(end+7)&~7
    os.pwrite(o,b"\0\0\0\0"+len(p).to_bytes(4,"little")+zlib.crc32(p).to_bytes(4,"little")+b"\0\0\0\0"+p+b"\0"*(n-end),c); os.pwrite(o,b"\1",c)
    return n
for r in range(2):
  for f in (nothing,three,one,pw):
    for co in (False,True):
      fd,o=mapped(4<<20); c=64; t=0
      for i in range(6000):
        if co: cold()
        a=time.perf_counter(); c=f(fd if f is pw else o,c); t+=time.perf_counter()-a
      print("RES",f.__name__,"cold" if co else "hot","%.2fus"%(t/6000*1e6))
