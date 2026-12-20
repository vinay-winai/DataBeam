"""Build the arm64 Android engines from pinned dependencies and patches."""
import argparse, hashlib, json, os, shutil, subprocess, urllib.request, zipfile
from pathlib import Path
ANDROID=Path(__file__).resolve().parents[1]
ROOT=ANDROID.parent

def run(args,**kw):
    print('>',*map(str,args),flush=True)
    subprocess.run(list(map(str,args)),check=True,**kw)


def apply_croc_patch(source, stamp_name, patch_file, stale_message):
    stamp = source / stamp_name
    patch = ROOT / 'patches' / patch_file
    digest = hashlib.sha256(patch.read_bytes()).hexdigest()
    if not stamp.exists():
        run(['git', '-c', 'safe.directory=' + ROOT.as_posix(), 'apply', '--directory=' + source.relative_to(ROOT).as_posix(), patch], cwd=ROOT)
        stamp.write_text(digest)
    elif stamp.read_text() != digest:
        raise SystemExit(stale_message)

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument('--sdk',type=Path,required=True)
    parser.add_argument('--ndk-version',default='28.2.13676358')
    tailcat = parser.add_mutually_exclusive_group()
    tailcat.add_argument('--tailcat', action='store_true', help='Build libcroc.so with Tailcat/DERP support (default)')
    tailcat.add_argument('--no-tailcat', dest='tailcat', action='store_false', help='Build a classic Croc engine for compatibility testing')
    parser.set_defaults(tailcat=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--croc-only',action='store_true',help='Rebuild only libcroc.so when libdatabeam_android.so is already staged')
    mode.add_argument('--rust-only',action='store_true',help='Rebuild only libdatabeam_android.so when libcroc.so is already staged')
    args=parser.parse_args()
    ndk=args.sdk/'ndk'/args.ndk_version
    prebuilt=ndk/'toolchains/llvm/prebuilt'/('windows-x86_64' if os.name=='nt' else 'linux-x86_64')
    clang=prebuilt/'bin'/('aarch64-linux-android26-clang.cmd' if os.name=='nt' else 'aarch64-linux-android26-clang')
    if not clang.exists():raise SystemExit(f'Install NDK (side by side) {args.ndk_version} in Android Studio SDK Manager first: {clang}')
    output=ANDROID/'app/src/main/jniLibs/arm64-v8a';output.mkdir(parents=True,exist_ok=True)
    env=dict(os.environ)
    if args.croc_only:
        if not (output / 'libdatabeam_android.so').is_file():
            raise SystemExit('--croc-only requires libdatabeam_android.so to already exist in jniLibs/arm64-v8a')
    else:
        env['CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER']=str(clang)
        env['CC_aarch64_linux_android']=str(clang)
        env['AR_aarch64_linux_android']=str(prebuilt/'bin'/('llvm-ar.exe' if os.name=='nt' else 'llvm-ar'))
        run(['cargo','build','--manifest-path',ANDROID/'native/Cargo.toml','--locked',
             '--features','descriptor-sources','--target','aarch64-linux-android','--release'],env=env,cwd=ROOT)
        shutil.copy2(ANDROID/'native/target/aarch64-linux-android/release/libdatabeam_android.so',output)
    if args.rust_only:
        if not (output / 'libcroc.so').is_file():
            raise SystemExit('--rust-only requires libcroc.so to already exist in jniLibs/arm64-v8a')
        print('Native Rust engine built; reused existing libcroc.so.')
        return
    recipe=json.loads((ANDROID/'croc-engine.json').read_text())
    work=ANDROID/'.tools/croc';work.mkdir(parents=True,exist_ok=True)
    archive=work/(recipe['upstream_tag']+'.zip')
    if not archive.exists() and (ROOT/'target/croc-build'/ (recipe['upstream_tag']+'.zip')).exists():
        shutil.copy2(ROOT/'target/croc-build'/(recipe['upstream_tag']+'.zip'),archive)
    if not archive.exists():urllib.request.urlretrieve('https://codeload.github.com/schollz/croc/zip/refs/tags/'+recipe['upstream_tag'],archive)
    if hashlib.sha256(archive.read_bytes()).hexdigest()!=recipe['source_sha256']:raise SystemExit('Croc source checksum mismatch')
    source=work/('croc-'+recipe['upstream_tag'].removeprefix('v'))
    if not source.exists():
        with zipfile.ZipFile(archive) as z:
            for item in z.infolist():
                if not (work/item.filename).resolve().is_relative_to(work.resolve()):raise SystemExit('Invalid archive path')
            z.extractall(work)
    patch_specs = (
        ('patch', '.databeam-patch', 'Croc patch changed; remove android/.tools/croc and rebuild'),
        ('source_patch', '.databeam-source-patch', 'Android source adapter changed; rebuild from fresh pinned Croc source'),
        ('route_patch', '.databeam-route-patch', 'Android local route patch changed; rebuild from fresh pinned Croc source'),
        ('receive_patch', '.databeam-receive-patch', 'Croc receive patch changed; rebuild from fresh pinned Croc source'),
        ('downloads_patch', '.databeam-downloads-patch', 'Croc Downloads patch changed; rebuild from fresh pinned Croc source'),
        ('revision_patch', '.databeam-revision-patch', 'Croc batch revision patch changed; rebuild from fresh pinned Croc source'),
        ('source_fd_patch', '.databeam-source-fd-patch', 'Croc descriptor adapter changed; rebuild from fresh pinned Croc source'),
        ('tailcat_patch', '.databeam-android-tailcat-patch', 'Android Tailcat patch changed; rebuild from fresh pinned Croc source'),
    )
    for key, stamp_name, stale_message in patch_specs:
        apply_croc_patch(source, stamp_name, recipe[key], stale_message)
    env.update(GOOS='android',GOARCH='arm64',CGO_ENABLED='1',CC=str(clang),GOTOOLCHAIN='go'+recipe['go_version'])
    # The stable engine uses Android's unprivileged netmon fallback and bionic DNS via cgo.
    build_tags = [] if args.tailcat else ['-tags', 'croc_no_tailcat']
    run(['go','build',*build_tags,'-buildmode=pie','-trimpath','-buildvcs=false','-ldflags','-s -w -X github.com/schollz/croc/v11/src/cli.Version='+recipe['engine_version'],'-o',output/'libcroc.so','.'],env=env,cwd=source)
    print('Native engines built. Run gradlew.bat assembleRelease for the stable APK or assembleTailcatTest for the separate test app.')
if __name__=='__main__':main()
