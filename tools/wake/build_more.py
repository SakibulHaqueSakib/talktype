"""More augmentation passes over the same TTS clips (new noise, room, lead-in each pass): pos_train_p<k>.npz, near_train_p<k>.npz.
usage: build_more.py <cache> <hf_pytorch_dir> <workers> <passes>"""
import sys, glob, json, random, pathlib, multiprocessing as mp
sys.path.insert(0, __file__.rsplit("/", 1)[0])
import build_features as B

if __name__ == "__main__":
    cache, src, nw, passes = pathlib.Path(sys.argv[1]), sys.argv[2], int(sys.argv[3]), int(sys.argv[4]); out = cache / "wake/feat"
    meta = [json.loads(l) for l in open(cache / "wake/tts/meta.jsonl")]
    files = sorted(glob.glob(str(cache / "fleurs-full/*/train/*.wav"))); rng = random.Random(1); rng.shuffle(files); fl_train = files[:int(len(files) * .85)]
    with mp.Pool(nw, B.init, (src,)) as p:
        for k in range(1, passes + 1):
            for kind, tag in (("pos", "pos"), ("neg", "near")):
                ms = [m for m in meta if m["kind"] == kind and m["split"] == "train"]
                rows = p.map(B.job_tts, [(m["file"], 50_000_000 * k + i, fl_train, 0) for i, m in enumerate(ms)], chunksize=16)
                B.pack(rows, out / f"{tag}_train_p{k}.npz", dict(p_start=[r[1] for r in rows], p_end=[r[2] for r in rows])); print(tag, k, len(rows), flush=True)
