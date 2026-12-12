//! Compiles the C++ shim and links the pinned Bergamot static libraries built
//! by `engines/bergamot/build.sh`. Set BERGAMOT_BUILD if they are elsewhere.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=BERGAMOT_BUILD");
    println!("cargo:rerun-if-changed=src/shim.cpp");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        build_windows();
        return;
    }
    build_linux();
}

fn build_windows() {
    println!("cargo:rerun-if-env-changed=OPENCC_DATA_DIR");
    let build = env::var_os("BERGAMOT_BUILD").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../engines/bergamot/build-win"),
        PathBuf::from,
    );
    let dist = if build.join("talktype_bergamot.lib").is_file() {
        build.clone()
    } else {
        build.join("dist")
    };
    let import_lib = dist.join("talktype_bergamot.lib");
    let dll = dist.join("talktype_bergamot.dll");
    assert!(
        import_lib.is_file() && dll.is_file(),
        "no Windows Bergamot build in {}: run engines/bergamot/build-win.ps1 or set BERGAMOT_BUILD",
        dist.display()
    );
    println!("cargo:rerun-if-changed={}", import_lib.display());
    println!("cargo:rerun-if-changed={}", dll.display());
    println!("cargo:rustc-link-search=native={}", dist.display());
    println!("cargo:rustc-link-lib=dylib=talktype_bergamot");

    let opencc_dir = env::var_os("OPENCC_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| dist.join("opencc"));
    if opencc_dir.is_dir() {
        println!(
            "cargo:rustc-env=TALKTYPE_OPENCC_DATA_DIR={}",
            opencc_dir.display()
        );
    }

    // Copy talktype_bergamot.dll next to compiled binaries and test executables
    // so `cargo test` and `talktype-dictate` find it without extra PATH setup.
    if let Ok(out_dir) = env::var("OUT_DIR") {
        let out_path = PathBuf::from(&out_dir);
        let profile = env::var("PROFILE").unwrap_or_default();
        if let Some(profile_dir) = out_path
            .ancestors()
            .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(profile.as_str()))
            .or_else(|| out_path.ancestors().nth(3))
        {
            for dir in [
                profile_dir.to_path_buf(),
                profile_dir.join("deps"),
                profile_dir.join("examples"),
            ] {
                if std::fs::create_dir_all(&dir).is_ok() {
                    let _ = std::fs::copy(&dll, dir.join("talktype_bergamot.dll"));
                }
            }
        }
    }
}

fn build_linux() {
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
