//! Compiles the C++ shim and links the pinned Bergamot static libraries built
//! by `engines/bergamot/build.sh` (Android: `build-android.sh`, into `build/android/<abi>`).
//! Set BERGAMOT_BUILD if they are elsewhere.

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
    // The source checkout is shared; objects and generated headers are per ABI on Android.
    let android = env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "android");
    let arm = env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|arch| arch == "aarch64");
    let build = if android {
        let abi = if arm { "arm64-v8a" } else { "x86_64" };
        build.join("android").join(abi)
    } else {
        build
    };
    assert!(
        build.join("libmarian.a").is_file(),
        "no Bergamot build in {}: run engines/bergamot/build{}.sh or set BERGAMOT_BUILD",
        build.display(),
        if android { "-android" } else { "" }
    );
    println!(
        "cargo:rerun-if-changed={}",
        build.join("libmarian.a").display()
    );

    // The same include paths and flags as Bergamot's own executables.
    let mut shim = cc::Build::new();
    if android {
        // As engines/bergamot/android.cmake: the compat header, and on ARM Marian's NEON and ruy switches
        // (they change the headers' types, so the shim must agree with the libraries).
        shim.include(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../engines/bergamot"))
            .flag("-include")
            .flag("android-compat.h")
            .define("PATHIE_ASSUME_UTF8_ON_UNIX", None);
        if arm {
            shim.define("ARM", None)
                .define("FMA", None)
                .define("SSE", None)
                .define("USE_RUY_SGEMM", "1")
                .flag("-flax-vector-conversions");
        }
    }
    let shim = shim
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
    let libs: Vec<PathBuf> = if android {
        // Everything the Android build produced: ruy's many small libraries on ARM, intgemm on x86.
        let mut found = Vec::new();
        archives(&build, &mut found);
        found
    } else {
        [
            "src/translator/libbergamot-translator-source.a",
            "libmarian.a",
            "marian-fork/src/3rd_party/sentencepiece/src/libsentencepiece_train.a",
            "marian-fork/src/3rd_party/sentencepiece/src/libsentencepiece.a",
            "marian-fork/src/3rd_party/intgemm/libintgemm.a",
            "libssplit.a",
        ]
        .map(|lib| build.join(lib))
        .into()
    };
    // Android: the NDK's LLVM tools; the host's GNU ones would not read its objects.
    let tool = |name: &str, gnu: &str| {
        if android {
            let ndk = env::var_os("NDK_HOME")
                .or_else(|| env::var_os("ANDROID_NDK_HOME"))
                .expect("NDK_HOME is not set");
            PathBuf::from(ndk)
                .join("toolchains/llvm/prebuilt/linux-x86_64/bin")
                .join(name)
        } else {
            PathBuf::from(gnu)
        }
    };
    run(Command::new(tool("ld.lld", "ld"))
        // Without this the final link could still drop "duplicate" C++
        // template sections in favour of ONNX Runtime's.
        .args(["-r", "--force-group-allocation", "-o"])
        .arg(&merged)
        .args(shim)
        .arg("--start-group")
        .args(libs)
        .arg("--end-group"));
    // GNU "unique" symbols stay global whatever objcopy is told, so those
    // get a prefix instead.
    let symbols = Command::new(tool("llvm-nm", "nm"))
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
    run(Command::new(tool("llvm-objcopy", "objcopy"))
        .args(["--wildcard", "--keep-global-symbol=tt_*"])
        .arg("--redefine-syms")
        .arg(&renames_file)
        .arg(&merged));
    let mut archive = cc::Build::new();
    archive.cpp(true); // links the C++ runtime
    if android {
        archive.cpp_link_stdlib(None::<&str>); // linked below, after the archive that needs it
    }
    archive.object(&merged).compile("talktype_bergamot");

    if android {
        // The one shared library that carries C++, so no libc++_shared.so to ship. It must come after the
        // archive: a static library only supplies what is already undefined. pcre2 and ruy are in the merged
        // object; there is no BLAS or OpenCC on Android.
        // Only these two from the NDK's library directory, which also holds a libc.a that must not
        // shadow the real libc: copy them into a directory of their own.
        let ndk = env::var_os("NDK_HOME")
            .or_else(|| env::var_os("ANDROID_NDK_HOME"))
            .expect("NDK_HOME is not set");
        let triple = if arm {
            "aarch64-linux-android"
        } else {
            "x86_64-linux-android"
        };
        let from = PathBuf::from(ndk)
            .join("toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib")
            .join(triple);
        let to = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("libcxx");
        std::fs::create_dir_all(&to).unwrap();
        for lib in ["libc++_static.a", "libc++abi.a"] {
            std::fs::copy(from.join(lib), to.join(lib)).unwrap();
        }
        println!("cargo:rustc-link-search=native={}", to.display());
        println!("cargo:rustc-link-lib=static=c++_static");
        println!("cargo:rustc-link-lib=static=c++abi");
        return;
    }
    for lib in ["pcre2-8", "lapack", "blas", "dl", "pthread"] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
    // The OpenCC runtime package, which has no unversioned .so link.
    println!("cargo:rustc-link-lib=dylib:+verbatim=libopencc.so.1.1");
}

/// Every static library under `dir`, but not the pcre2 build tree's copy of the installed one.
fn archives(dir: &std::path::Path, found: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
    entries.sort_by_key(|entry| entry.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            if !["pcre2", "source", "dl"].contains(&entry.file_name().to_str().unwrap_or("")) {
                archives(&path, found);
            }
        } else if path.extension().is_some_and(|ext| ext == "a") {
            found.push(path);
        }
    }
}

fn run(command: &mut Command) {
    let status = command.status();
    assert!(
        status.as_ref().is_ok_and(|status| status.success()),
        "{command:?} failed: {status:?}"
    );
}
