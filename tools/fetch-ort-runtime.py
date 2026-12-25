#!/usr/bin/env python3
"""获取本地离线翻译所需的 ONNX Runtime 运行时 onnxruntime.dll（Windows x64）。

用法：
    python tools/fetch-ort-runtime.py [输出目录，默认 dist/windows-x64]

说明：
- 从 PyPI 下载 onnxruntime 1.20.1（cp313 win_amd64 wheel，MIT 许可）并提取
  onnxruntime/capi/onnxruntime.dll（约 13.6MB）。
- 校验 wheel 与 DLL 的 SHA-256；也可用环境变量 ORT_WHEEL 指定本地已下载的 wheel，
  或 ORT_DLL 指定本地已有的 onnxruntime.dll（跳过网络下载）。
- 仅构建/打包需要此文件；源码仓库不包含二进制。
"""
import hashlib
import io
import os
import shutil
import sys
import tempfile
import urllib.request
import zipfile

WHEEL_URL = (
    "https://files.pythonhosted.org/packages/d8/e0/"
    "50db43188ca1c945decaa8fc2a024c33446d31afed40149897d4f9de505f/"
    "onnxruntime-1.20.1-cp313-cp313-win_amd64.whl"
)
WHEEL_SHA256 = "d30367df7e70f1d9fc5a6a68106f5961686d39b54d3221f760085524e8d38e16"
DLL_MEMBER = "onnxruntime/capi/onnxruntime.dll"
DLL_SHA256 = "9a57bad0bf1c141d64f2cf735c7fbf2adac2d0e6567b5d5e3bdd8917e8e720c4"
DLL_SIZE = 13557816


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    dest_dir = sys.argv[1] if len(sys.argv) > 1 else os.path.join("dist", "windows-x64")
    os.makedirs(dest_dir, exist_ok=True)
    dest = os.path.join(dest_dir, "onnxruntime.dll")

    local_dll = os.environ.get("ORT_DLL")
    if local_dll and os.path.isfile(local_dll):
        if os.path.abspath(local_dll) != os.path.abspath(dest):
            shutil.copy2(local_dll, dest)
    else:
        local_wheel = os.environ.get("ORT_WHEEL")
        tmp_wheel = None
        if local_wheel and os.path.isfile(local_wheel):
            wheel_path = local_wheel
        else:
            print("downloading onnxruntime wheel (about 11MB) ...")
            fd, tmp_wheel = tempfile.mkstemp(suffix=".whl")
            os.close(fd)
            with urllib.request.urlopen(WHEEL_URL, timeout=120) as resp, open(tmp_wheel, "wb") as out:
                shutil.copyfileobj(resp, out)
            wheel_path = tmp_wheel
        try:
            digest = sha256_file(wheel_path)
            if digest != WHEEL_SHA256:
                print(f"wheel SHA-256 mismatch: {digest}", file=sys.stderr)
                return 1
            with zipfile.ZipFile(wheel_path) as z:
                data = z.read(DLL_MEMBER)
            if len(data) != DLL_SIZE or hashlib.sha256(data).hexdigest() != DLL_SHA256:
                print("extracted onnxruntime.dll failed integrity check", file=sys.stderr)
                return 1
            with open(dest, "wb") as f:
                f.write(data)
        finally:
            if tmp_wheel and os.path.exists(tmp_wheel):
                os.remove(tmp_wheel)

    if not os.path.isfile(dest) or sha256_file(dest) != DLL_SHA256:
        print("onnxruntime.dll missing or invalid at", dest, file=sys.stderr)
        return 1
    print("ok:", dest, f"({DLL_SIZE} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
