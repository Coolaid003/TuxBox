//! Scratch: print a request's stage and required features.
fn main() {
    let bytes = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let ex = tuxbox_xshader::extract(&bytes).unwrap();
    println!("{:?} features={:?} root_flags={:?}", ex.stage, ex.required_features.map(|f| format!("{f:#x}")), ex.root_sig.as_ref().map(|r| format!("{:#x}", r.flags)));
}
