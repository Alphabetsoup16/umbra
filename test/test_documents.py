import os
from pathlib import Path
import runpy
import tempfile
import time

lib = runpy.run_path("integrations/hermes/hermes-umbra/documents.py")
save,load,key = (lib[n] for n in ("save","load","key"))
settings = save.__globals__
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()/"documents"
    settings["ROOT"] = root
    a,b = key("a"),key("b")
    save(a,b"x"*10000)
    file = root/(a+".gz")
    assert load(a)==b"x"*10000 and file.stat().st_size<200
    assert file.stat().st_mode & 0o077 == 0
    os.utime(file,(1,1))
    assert load(a) is None and not file.exists()
    file.write_bytes(b"not compressed")
    file.chmod(0o600)
    assert load(a) is None
    settings["MAX_BYTES"]=100
    save(a,os.urandom(60))
    save(b,os.urandom(60))
    assert load(a) is None and load(b)
    # Replacing a snapshot should count only the new size against the cache.
    settings["MAX_BYTES"]=175
    save(a,os.urandom(60))
    older=root/(b+".gz")
    os.utime(older,(time.time()-5,)*2)
    save(a,os.urandom(60))
    assert load(b) and load(a)
    settings["MAX_BYTES"]=100
    save(b,os.urandom(60))
    token="a"*32
    preview=lib["preview_name"]("session",token)
    image=b"\x89PNG\r\n\x1a\nfixture"
    save(preview,image,True)
    assert not lib["take_preview"]("other",token)
    assert lib["take_preview"]("session",token)==image
    assert not lib["take_preview"]("session",token)
    save(preview,image,True)
    os.utime(root/(preview+".png"),(time.time()-601,)*2)
    assert not lib["take_preview"]("session",token)
    file.symlink_to(root/(b+".gz"))
    try:
        load(a)
        assert False
    except OSError:
        pass
    root.chmod(0o755)
    try:
        load(b)
        assert False
    except ValueError:
        pass

body="x"*20000+"\n## Results\n| Data | Score |\n|--|--|\n| Emerald | 19 |\nAppendix"
rows,info,ids=lib["select"]([body],"table","emerald")
assert len(ids)==1 and "19" in rows[ids[0]][2] and info
assert "".join(x[2] for x in rows)==body
assert lib["select"]([body],"search",'emerald " OR *')[2][0]==ids[0]
assert not lib["select"]([body],"search","absent")[2]
assert lib["select"](["first","second","third"],"read",page=2,end=3)[2]==[1,2]
rows,_,ids=lib["select"](["Table 34 test","| Type | Volume |\n|---|---|\n| grain | 3 |\n","See Tab.\u00a03 for estimates."],"search","Table 3")
assert ids[:2]==[2,1]
assert lib["select"](["Figure 15","Fig. 5: Plot"],"search","figure 5")[2][0]==1
