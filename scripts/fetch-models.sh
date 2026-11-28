#!/usr/bin/env bash
# Derived from WPods native/fetch-models.ps1 and native/export-models.ps1 (GPL-3.0): same sources, same pinned
# commits, same SHA-256 hashes. Downloads the mic models of linpods-dsp into
# ${XDG_DATA_HOME:-$HOME/.local/share}/linpods/models. Idempotent: a file whose hash already matches is skipped.
#
# Differences from WPods:
# - NSNet2: WPods exports nsnet2_48k.onnx with a Python script (GRU states made graph inputs/outputs). linpods-dsp
#   does the same graph surgery in Rust when it loads the model, so the upstream file is fetched as is.
# - DeepFilterNet3_onnx.tar.gz: WPods copies it out of the pinned libDF v0.5.6 source tarball. Here it comes from
#   the same commit directly; its SHA-256 was taken from that commit's checkout (length 7983136 bytes, the length
#   WPods checks in DeepFilter.cs).
# Licenses: DPDFNet Apache-2.0, FastEnhancer MIT, GTCRN MIT, NSNet2 weights CC BY 4.0 (code MIT),
# DeepFilterNet MIT OR Apache-2.0.
set -euo pipefail

dest="${XDG_DATA_HOME:-$HOME/.local/share}/linpods/models"

dpdfnet='https://huggingface.co/Ceva-IP/DPDFNet/resolve/dd6818d00f50c836fed43a6243ebe49116de5964/onnx'
fastenhancer='https://github.com/aask1357/fastenhancer/releases/download'
gtcrn='https://raw.githubusercontent.com/Xiaobin-Rong/gtcrn/502ebfab64da7c4a9af78dcb9c6ceef1ebb01c73/stream/onnx_models'
nsnet2='https://raw.githubusercontent.com/microsoft/DNS-Challenge/5582dcf5ba43155621de72a035eb54a7d233af14/NSNet2-baseline'
dfn='https://raw.githubusercontent.com/Rikorose/DeepFilterNet/978576aa8400552a4ce9730838c635aa30db5e61/models'

# name  url  sha256
models=(
  "dpdfnet2_48khz_hr.onnx $dpdfnet/dpdfnet2_48khz_hr.onnx 7f0575a5cec0ba4ffd8f8bd657e06d007e4ccdd955d76faab922b9d3291dc14b"
  "dpdfnet8_48khz_hr.onnx $dpdfnet/dpdfnet8_48khz_hr.onnx 7b3afbb260a08fe9af3d16e3bda992971be1e7e951d1dee7c2d235f5c43f5631"
  "fastenhancer48k_t.onnx $fastenhancer/onnx-48khz-v1/fastenhancer_t.onnx 1993a3f58ae95d959123b3d28779c2800e0f016d6f4e1177f1213144f301b89c"
  "fastenhancer48k_b.onnx $fastenhancer/onnx-48khz-v1/fastenhancer_b.onnx 70e23bba3d41e80d30ebc5eba39d9df64f0e0315f31c772022bb17576c4d96bf"
  "fastenhancer48k_s.onnx $fastenhancer/onnx-48khz-v1/fastenhancer_s.onnx f04ece2beed330da367264c54cedded62f65a117fbde5c005d3a88fc796d0ba3"
  "fastenhancer48k_m.onnx $fastenhancer/onnx-48khz-v1/fastenhancer_m.onnx c7da800810b583f4734d757c6e14d235f3eec81476121b595743e5866b66efa2"
  "fastenhancer48k_l.onnx $fastenhancer/onnx-48khz-v1/fastenhancer_l.onnx d7138309ec98266c668b2f86658fcc8f4e82ded67cd7fc8d6598534104b4bf89"
  "gtcrn_simple.onnx $gtcrn/gtcrn_simple.onnx b4718df6228e7bdf1a8a435cf98f838636eb2fd331acabf86ba87c5192ebcb87"
  "fevd_gtcrn_spec.onnx $fastenhancer/onnx-vd-v1.0.0/gtcrn.spec.onnx 35e0aa36dabe7faa2a21dadad3c4e2702c52520ba43b277c16a8c63e0815d8cc"
  "nsnet2-20ms-48k-baseline.onnx $nsnet2/nsnet2-20ms-48k-baseline.onnx e7386855e8cb99b8b502eedb891a243e8746c019b6d29327633e2344ca520453"
  "DeepFilterNet3_onnx.tar.gz $dfn/DeepFilterNet3_onnx.tar.gz c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616"
)

mkdir -p "$dest"
for entry in "${models[@]}"; do
  read -r name url sha <<<"$entry"
  file="$dest/$name"
  if [[ -f $file ]] && echo "$sha  $file" | sha256sum -c --status; then
    continue
  fi
  curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o "$file.part" "$url"
  if ! echo "$sha  $file.part" | sha256sum -c --status; then
    rm -f "$file.part"
    echo "SHA-256 mismatch for $url" >&2
    exit 1
  fi
  mv "$file.part" "$file"
  echo "fetched $name"
done
echo "models in $dest"
