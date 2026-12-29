"""say.py <common/mod.rs>: the test program also says which adapter it runs on and which shaders it read from disk. Only while it builds; never committed."""
import sys
p=sys.argv[1]; s=open(p,encoding="utf-8",newline="").read()
a="        let limits = adapter.limits();\n"; assert s.count(a)==1
s=s.replace(a,"""        eprintln!("adapter: {:?}", adapter.get_info());
        struct Say;
        impl log::Log for Say {
            fn enabled(&self, _: &log::Metadata) -> bool { true }
            fn log(&self, r: &log::Record) { let t = r.args().to_string(); if t.contains("[helio-shader]") { eprintln!("{t}"); } }
            fn flush(&self) {}
        }
        static SAY: Say = Say;
        if log::set_logger(&SAY).is_ok() { log::set_max_level(log::LevelFilter::Info); }
"""+a)
open(p,"w",encoding="utf-8",newline="").write(s)
