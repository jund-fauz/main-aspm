fn main() {
    println!("cargo:rerun-if-changed=aspm.rc");
    println!("cargo:rerun-if-changed=aspm.ico");
    embed_resource::compile("aspm.rc", embed_resource::NONE).manifest_optional().unwrap();
}
