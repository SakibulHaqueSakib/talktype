//! Compiles the C++ shim and links the pinned Bergamot static libraries built
//! by `engines/bergamot/build.sh`. Set BERGAMOT_BUILD if they are elsewhere.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=BERGAMOT_BUILD");
    println!("cargo:rerun-if-changed=src/shim.cpp");
    let build = env::var_os("BERGAMOT_BUILD").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../engines/bergamot/build"),
        PathBuf::from,
    );
    let inference = build.join("source/inference");
    let marian = inference.join("marian-fork/src");
    assert!(
        build.join("libmarian.a").is_file(),
        "no Bergamot build in {}: run engines/bergamot/build.sh or set BERGAMOT_BUILD",
        build.display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        build.join("libmarian.a").display()
    );

    // The same include paths and flags as Bergamot's own executables.
    let shim = cc::Build::new()
        .cpp(true)
        .std("c++17")
        .opt_level(3)
        .define("NDEBUG", None)
        .warnings(false) // from Marian's headers
        .include(&inference)
        .include(inference.join("src"))
        .include(&marian)
        .include(marian.join("3rd_party"))
        .include(marian.join("3rd_party/SQLiteCpp/include"))
        .include(marian.join("3rd_party/sentencepiece"))
        .include(marian.join("3rd_party/sentencepiece/third_party/protobuf-lite"))
        .include(marian.join("3rd_party/fbgemm/include"))
        .include(marian.join("3rd_party/intgemm"))
        .include(marian.join("3rd_party/ruy"))
        .include(build.join("marian-fork/src/3rd_party/intgemm"))
        .include(build.join("marian-fork/src/3rd_party"))
        .include(build.join("local/include"))
        .include(inference.join("3rd_party/ssplit-cpp/src/ssplit"))
        .file("src/shim.cpp")
        .compile_intermediates();

    // Sentencepiece brings its own protobuf, which clashes with the one inside
    // sherpa-onnx's ONNX Runtime. So link the shim and Bergamot into a single
    // object first, and hide every symbol in it but the shim's own.
    let merged = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("bergamot.o");
    run(Command::new("ld")
        // Without this the final link could still drop "duplicate" C++
        // template sections in favour of ONNX Runtime's.
        .args(["-r", "--force-group-allocation", "-o"])
        .arg(&merged)
        .args(shim)
        .arg("--start-group")
        .args(
            [
                "src/translator/libbergamot-translator-source.a",
                "libmarian.a",
                "marian-fork/src/3rd_party/sentencepiece/src/libsentencepiece_train.a",
                "marian-fork/src/3rd_party/sentencepiece/src/libsentencepiece.a",
                "marian-fork/src/3rd_party/intgemm/libintgemm.a",
                "libssplit.a",
            ]
            .map(|lib| build.join(lib)),
        )
        .arg("--end-group"));
    // GNU "unique" symbols stay global whatever objcopy is told, so those
    // get a prefix instead.
    let symbols = Command::new("nm")
        .arg("-P")
        .arg(&merged)
        .output()
        .expect("nm failed");
    let renames: String = String::from_utf8_lossy(&symbols.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let name = fields.next()?;
            (fields.next() == Some("u")).then(|| format!("{name} bergamot_{name}\n"))
        })
        .collect();
    let renames_file = merged.with_extension("renames");
    std::fs::write(&renames_file, renames).unwrap();
    run(Command::new("objcopy")
        .args(["--wildcard", "--keep-global-symbol=tt_*"])
        .arg("--redefine-syms")
        .arg(&renames_file)
        .arg(&merged));
    cc::Build::new()
        .cpp(true) // links the C++ runtime
        .object(&merged)
        .compile("talktype_bergamot");

    for lib in ["pcre2-8", "lapack", "blas", "dl", "pthread"] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
    // The OpenCC runtime package, which has no unversioned .so link.
    println!("cargo:rustc-link-lib=dylib:+verbatim=libopencc.so.1.1");
}

fn run(command: &mut Command) {
    let status = command.status();
    assert!(
        status.as_ref().is_ok_and(|status| status.success()),
        "{command:?} failed: {status:?}"
    );
}
