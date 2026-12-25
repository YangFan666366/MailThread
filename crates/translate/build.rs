fn main() {
    println!("cargo:rerun-if-changed=native/ort_shim.c");
    println!("cargo:rerun-if-changed=native/include/onnxruntime_c_api.h");
    cc::Build::new()
        .file("native/ort_shim.c")
        .include("native/include")
        .warnings(false)
        .opt_level(2)
        .compile("ort_shim");
}
