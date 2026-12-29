// Prints the Roaming and Local AppData folders as Windows gives them to a program started from here.
#[repr(C)] struct G(u32,u16,u16,[u8;8]);
#[link(name="shell32")] extern "system" { fn SHGetKnownFolderPath(id:*const G, f:u32, t:*mut core::ffi::c_void, out:*mut *mut u16)->i32; }
fn p(g:G)->String{unsafe{let mut o=std::ptr::null_mut();if SHGetKnownFolderPath(&g,0,std::ptr::null_mut(),&mut o)!=0{return "none".into()}let mut l=0;while *o.add(l)!=0{l+=1}String::from_utf16_lossy(std::slice::from_raw_parts(o,l))}}
fn main(){println!("{}|{}",p(G(0x3EB685DB,0x65F9,0x4CF6,[0xA0,0x3A,0xE3,0xEF,0x65,0x72,0x9F,0x3D])),p(G(0xF1B32785,0x6FBA,0x4FCF,[0x9D,0x55,0x7B,0x8E,0x7F,0x15,0x70,0x91])));}
