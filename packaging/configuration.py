"""Names used by release archives on supported systems."""
import pathlib
import platform

# The model file of strong noise suppression, which every package carries in `models/`
# (`Contents/Resources/models/` of the macOS bundle), where the client reads it (ADR 0733).
NOISE_MODEL = (pathlib.Path(__file__).resolve().parent.parent
               / "vendor/deep_filter-0.5.7-pre/models/DeepFilterNet3_ll_onnx.tar.gz")


def architecture(machine=None):
    machine = (platform.machine() if machine is None else machine).lower()
    names = {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64", "amd64": "x86_64"}
    if machine not in names:
        raise ValueError(f"unsupported release architecture: {machine}")
    return names[machine]
