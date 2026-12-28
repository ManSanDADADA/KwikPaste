"""Build/cache Microsoft's pinned CPU-only static ORT; no DLLs or minimal/ORT-only format.

Run with a Python environment containing cmake and ninja. Windows needs a Visual C++
developer environment (x64 by default, arm64 with that toolset); macOS needs Xcode.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import urllib.request

ROOT = Path(__file__).resolve().parent
VERSION = '1.31.0'
COMMIT = '402979ac1bef89dcd55add41eaa7277c407599eb'


def run(command, **kwargs):
    print(subprocess.list2cmdline([str(x) for x in command]), flush=True)
    return subprocess.run(command, check=True, **kwargs)


def mirror_dependencies(source):
    """Cache the pinned CPU dependencies using verified upstream bytes, not CMake TLS."""
    needed = {'abseil_cpp', 're2', 'protoc_win64', 'protobuf', 'date', 'mp11', 'json',
              'pytorch_cpuinfo', 'microsoft_gsl', 'microsoft_wil', 'safeint', 'flatbuffers', 'onnx',
              'eigen', 'dlpack', 'cxxopts', 'psimd', 'fp16'}
    mirror = ROOT / '.cache/deps'
    for line in (source / 'cmake/deps.txt').read_text(encoding='utf-8').splitlines():
        if not line or line.startswith('#'):
            continue
        name, url, sha = line.split(';')
        if name not in needed:
            continue
        path = mirror / url.removeprefix('https://')
        if path.is_file() and hashlib.sha1(path.read_bytes()).hexdigest() == sha:
            continue
        print('Cache dependency', name, url, flush=True)
        with urllib.request.urlopen(url, timeout=90) as response:
            data = response.read()
        if hashlib.sha1(data).hexdigest() != sha:
            raise RuntimeError('Upstream dependency checksum mismatch: ' + name)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    return mirror


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--target', choices=['x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc',
                                             'aarch64-apple-darwin', 'x86_64-apple-darwin'],
                        default='x86_64-pc-windows-msvc')
    args = parser.parse_args()
    macos = args.target.endswith('apple-darwin')
    if sys.platform != ('darwin' if macos else 'win32'):
        raise RuntimeError('Build this target on its own operating system')
    prefix, suffix = ('lib', '.a') if macos else ('', '.lib')
    ops = ROOT / 'required_operators.config'
    key = hashlib.sha256(ops.read_bytes()).hexdigest()[:12]
    build = ROOT / f'.cache/ort-{VERSION}-{args.target}-{key}'
    stamp = build / 'complete.json'
    recipe_sha = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
    merged = build / f'Release/{prefix}onnxruntime{suffix}'
    if stamp.is_file() and merged.is_file() and json.loads(stamp.read_text()).get('recipe_sha256') == recipe_sha:
        print('Cached ORT:', build / 'Release')
        return
    source = ROOT / '.cache/onnxruntime-src'
    if not source.exists():
        run(['git', '-c', 'core.longpaths=true', 'clone', '--depth', '1', '--branch', 'v' + VERSION,
             'https://github.com/microsoft/onnxruntime.git', source])
    actual = subprocess.check_output(['git', '-C', source, 'rev-parse', 'HEAD'], text=True).strip()
    if actual != COMMIT:
        raise RuntimeError('Unexpected ORT checkout: ' + actual)
    if args.target == 'aarch64-apple-darwin':
        # MLAS has no NCHWc kernels here, so Conv + activation pairs stay as FusedConv.
        text = ops.read_text(encoding='utf-8') + 'com.microsoft;1;FusedConv\n'
        build.mkdir(parents=True, exist_ok=True)
        ops = build / 'required_operators.config'
        ops.write_text(text, encoding='utf-8')
    cmake = shutil.which('cmake')
    if not cmake or not shutil.which('ninja'):
        raise RuntimeError('Install cmake >=3.28 and ninja in the active Python environment')
    command = [sys.executable, source / 'tools/ci_build/build.py', '--config', 'Release', '--update', '--build',
               '--build_dir', build, '--skip_tests', '--skip_submodule_sync',
               '--compile_no_warning_as_error', '--cmake_generator', 'Ninja', '--cmake_path', cmake,
               '--include_ops_by_config', ops, '--disable_ml_ops', '--disable_generation_ops']
    if macos:
        # KleidiAI's SME kernels would run only on Macs newer than the CI machines that test this.
        command += ['--parallel', '0', '--no_kleidiai', '--osx_arch',
                    'arm64' if args.target.startswith('aarch64') else 'x86_64']
    else:
        command += ['--parallel', '8', '--enable_msvc_static_runtime',
                    '--cmake_deps_mirror_dir', mirror_dependencies(source)]
    command += ['--cmake_extra_defines', 'onnxruntime_BUILD_UNIT_TESTS=OFF', 'onnxruntime_BUILD_SHARED_LIB=OFF',
               'onnxruntime_USE_DML=OFF', 'onnxruntime_USE_CUDA=OFF', 'onnxruntime_USE_TENSORRT=OFF',
               'onnxruntime_USE_TELEMETRY=OFF', 'onnxruntime_USE_MIMALLOC=OFF', 'CMAKE_OBJECT_PATH_MAX=160']
    if macos:
        command += ['CMAKE_OSX_DEPLOYMENT_TARGET=10.15']
    # ORT's dependency patches fail with Strawberry Perl's old patch.exe, which comes first on CI's PATH.
    git_patch = Path(shutil.which('git')).parents[1] / 'usr/bin/patch.exe'
    if git_patch.is_file():
        command += ['Patch_EXECUTABLE=' + git_patch.as_posix()]
    # Ninja uses the loaded MSVC target environment; it must not receive --arm64.
    if args.target == 'aarch64-pc-windows-msvc':
        if os.environ.get('VSCMD_ARG_TGT_ARCH', '').lower() != 'arm64':
            raise RuntimeError('Load the x64_arm64 MSVC toolset first')
        command += ['CMAKE_SYSTEM_PROCESSOR=ARM64']
    run(command, cwd=source)
    release = build / 'Release'
    if not (release / f'{prefix}onnxruntime_session{suffix}').is_file():
        raise RuntimeError('ORT static session library was not produced')
    # ort-sys' split-library layout assumes re2 even when reduced ORT omits it.
    # Merge only built static archives, retaining normal linker dead-code elimination.
    libraries = sorted(release.glob(f'{prefix}onnxruntime_*{suffix}'))
    libraries = [p for p in libraries if p.name != 'onnxruntime_providers_shared.lib']
    libraries += sorted((release / '_deps').rglob('*' + suffix))
    libraries += sorted((release / 'model_package').glob('*' + suffix))
    libraries = [p for p in libraries if p.stem not in {'libprotobuf', 'libprotoc', 'libupb'}]
    if macos:
        run(['libtool', '-static', '-o', merged, *libraries])
    else:
        response = build / 'merge.rsp'
        response.write_text('\n'.join('"' + str(p) + '"' for p in libraries), encoding='utf-8')
        run(['lib.exe', '/NOLOGO', '/OUT:' + str(merged), '@' + str(response)])
    stamp.write_text(json.dumps(dict(version=VERSION, commit=COMMIT, target=args.target, recipe_sha256=recipe_sha,
                                    ops_sha256=hashlib.sha256(ops.read_bytes()).hexdigest(),
                                    flags=[str(x) for x in command]), indent=2), encoding='utf-8')
    print('ORT_LIB_LOCATION=' + str(release))


if __name__ == '__main__':
    main()
