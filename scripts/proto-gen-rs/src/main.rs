//! proto-gen-rs <repo root>: writes the tonic server and prost messages for
//! cold.proto to crates/plausibility-memory/src/grpc/, and prints the path of
//! the vendored protoc (for the Go code generators).

fn main() {
    let root = std::env::args().nth(1).expect("usage: proto-gen-rs <repo root>");
    let protoc = protoc_bin_vendored::protoc_bin_path().expect("vendored protoc");
    if std::env::args().nth(2).as_deref() == Some("--protoc") {
        println!("{}", protoc.display());
        return;
    }
    // SAFETY: single-threaded, before any other use of the environment.
    unsafe { std::env::set_var("PROTOC", &protoc) };
    let out = format!("{root}/crates/plausibility-memory/src/grpc");
    std::fs::create_dir_all(&out).expect("create output directory");
    tonic_prost_build::configure()
        .build_client(true)
        .build_server(true)
        .out_dir(&out)
        .compile_protos(
            &[format!("{root}/proto/plausibility/cold/v1/cold.proto")],
            &[format!("{root}/proto")],
        )
        .expect("compile cold.proto");
    println!("wrote {out}/plausibility.cold.v1.rs");
}
