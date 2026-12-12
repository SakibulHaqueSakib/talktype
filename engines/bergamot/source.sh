# Sourced by build.sh and build-android.sh: check out the pinned inference source and its
# inference-only submodules into $build/source (sets $source_dir).
build="${build:-$PWD/build}"
source_dir="$build/source"
pin=$(cat "$(dirname "${BASH_SOURCE[0]}")/PIN")
if [[ ! -d "$source_dir/.git" ]]; then
    git init "$source_dir"
    git -C "$source_dir" remote add origin https://github.com/mozilla/translations.git
fi
if ! git -C "$source_dir" cat-file -e "$pin^{commit}" 2>/dev/null; then
    git -C "$source_dir" fetch --depth=1 origin "$pin"
fi
git -C "$source_dir" checkout --detach "$pin"
# Marian runs its own recursive update during configuration. Limit it to
# inference dependencies even when the upstream checkout also has training tools.
git -C "$source_dir" config --replace-all submodule.active inference/3rd_party/ssplit-cpp
for module in intgemm onnxjs ruy sentencepiece simd_utils; do
    git -C "$source_dir" config --add submodule.active "inference/marian-fork/src/3rd_party/$module"
done
git -C "$source_dir" submodule update --init --recursive --depth=1 --jobs=4
