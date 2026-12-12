//! Fetch a signed catalogue pack into a caller-supplied model directory.
use std::path::Path;

fn main() -> talktype_models::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [pack, folder] = args.as_slice() else {
        return Err("usage: fetch_pack <pack-id> <models-dir>".into());
    };
    talktype_models::embedded()?.download_pack(Path::new(folder), None, pack, |p| {
        eprintln!("{}: {}/{} bytes", p.pack, p.completed_bytes, p.total_bytes);
    })
}
