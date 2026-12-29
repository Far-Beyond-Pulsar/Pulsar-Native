# probe.py <shadow_casters.rs>: adds the prints for a texel outside; changes no assert
import sys
p=sys.argv[1]; s=open(p,encoding="utf-8",newline="").read(); nl="\r\n" if "\r\n" in s else "\n"
old="                    apart.outside += usize::from(!near(if one { &b } else { &a }, i));"+nl
assert s.count(old)==1
new=old+'''                    if !near(if one { &b } else { &a }, i) {
                        let (tx, ty) = (i as i32 % size, i as i32 / size);
                        eprintln!("OUTSIDE {when}: face {face} tile {tile:?} texel ({tx}, {ty}) one {one}; got want empty");
                        for y in (ty - 3).max(0)..(ty + 4).min(size) {
                            let mut row = format!("  y {y}, x from {}:", (tx - 3).max(0));
                            for x in (tx - 3).max(0)..(tx + 4).min(size) {
                                let k = (y * size + x) as usize;
                                row += &format!(" [{:.8} {:.8} {:.8}]", a[k], b[k], empty[k]);
                            }
                            eprintln!("{row}");
                        }
                    }
'''.replace("\n",nl)
open(p,"w",encoding="utf-8",newline="").write(s.replace(old,new))
