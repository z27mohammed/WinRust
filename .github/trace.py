import sys
f="plugins/rust-settings/src/bright.rs"; s=open(f,encoding="utf-8").read()
a="            (GetMonitorBrightness(h, &mut min, &mut cur, &mut max) != 0)"; assert s.count(a)==1
T='            { use std::io::Write; if let Some(p) = std::env::var_os("DDC_TRACE") { let _ = std::fs::OpenOptions::new().create(true).append(true).open(p).and_then(|mut f| writeln!(f, "%s")); } }\n'
s=s.replace(a,T%"ask"+a)
b="        let (m, mut n) = (m as HMONITOR, 0);\n"; assert s.count(b)==1
s=s.replace(b,b+T%"ddc")
open(f,"w",encoding="utf-8",newline="").write(s)
