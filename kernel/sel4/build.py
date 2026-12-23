"""Prepare pinned upstream sources, build seL4 and package the selected target."""
import argparse
import fcntl
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0,str(ROOT/"tools"))
import violet_toolchain as tc
PORT = ROOT / "platform/sel4"
BUILD = ROOT / "build/sel4"
FACTORY = ROOT / "build/xt2163dl/S3RHS32.20-42-13-2-3-2/stock"
KERNEL = ("seL4-17.0.0", "https://codeload.github.com/seL4/seL4/tar.gz/refs/tags/17.0.0",
          "cda7844ba516ba8920ba1f24ec8ab98302f0527007c1ec0cfe294aa46443b0fe")
DTC = ("dtc-1.7.2", "https://codeload.github.com/dgibson/dtc/tar.gz/refs/tags/v1.7.2",
       "8f1486962f093f28a2f79f01c1fd82f144ef640ceabe555536d43362212ceb7c")
BEARSSL = ("bearssl-0.6", "https://bearssl.org/bearssl-0.6.tar.gz",
           "6705bba1714961b41a728dfc5debbe348d2966c117649392f8c8139efc83ff14")

def ensure_archive(package):
    name, url, digest = package
    cache = BUILD / "downloads"
    cache.mkdir(parents=True, exist_ok=True)
    archive = cache / (name + ".tar.gz")
    with (cache / ".lock").open("a+") as lf:
        fcntl.flock(lf, fcntl.LOCK_EX)
        if not archive.exists():
            with tempfile.TemporaryDirectory(dir=cache) as tmp:
                download = Path(tmp) / "download"
                subprocess.run(["curl", "-fLsS", "--retry", "2", url, "-o", download], check=True)
                if hashlib.sha256(download.read_bytes()).hexdigest() != digest:
                    sys.exit("Unexpected download checksum for " + name)
                download.replace(archive)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
            sys.exit("Invalid cached archive: " + str(archive))
    return archive

def source(package, destination):
    name, url, digest = package
    if destination.is_dir():
        return
    archive = ensure_archive(package)
    destination.parent.mkdir(parents=True, exist_ok=True)
    with (destination.parent / f".unpack-{name}.lock").open("a+") as lf:
        fcntl.flock(lf, fcntl.LOCK_EX)
        if destination.is_dir():
            return
        with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
            subprocess.run(["tar", "xf", archive, "-C", tmp], check=True)
            (Path(tmp) / name).rename(destination)

def fetch_shared():
    """The pinned sources every target compiles against (dtc's libfdt, BearSSL),
    for the AArch64 builds, which do not run build_target."""
    BUILD.mkdir(parents=True,exist_ok=True)
    with (BUILD / ".shared.lock").open("a+") as lf:
        fcntl.flock(lf, fcntl.LOCK_EX)
        source(DTC, BUILD / DTC[0])
        source(BEARSSL, BUILD / BEARSSL[0])

def update(path, data):
    if not path.exists() or path.read_bytes()!=data:
        path.write_bytes(data)

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target",choices=["qemu","moto","qemu64"])
    target=parser.parse_args().target
    if target=="qemu64":
        # The AArch64 bring-up target has its own kernel configuration, delta
        # manifest and image (kernel/sel4/aarch64, targets/qemu64); nothing below runs for it.
        subprocess.run([sys.executable,ROOT/"targets/qemu64/build.py"],check=True)
        return
    out=BUILD/target
    out.mkdir(parents=True,exist_ok=True)
    with (out/"build.lock").open("a+") as lock:
        fcntl.flock(lock,fcntl.LOCK_EX)
        build_target(target,out)

def _kernel_python():
    venv_py = ROOT / "build/sel4/venv/bin/python3"
    if venv_py.exists():
        return venv_py
    for cand in (tc.toolchain_bin("python3", repo=ROOT), tc.toolchain_bin("python3.12", repo=ROOT),
                 tc.find_python_310_plus(repo=ROOT)):
        if cand and subprocess.run([str(cand), "-c", "import ply, jinja2, yaml"], capture_output=True).returncode == 0:
            return cand
    sys.exit("Run make setup once to install the kernel build's Python dependencies.")


def build_target(target,out):
    clang = tc.find_llvm_bin("clang", repo=ROOT)
    objdump = tc.find_llvm_bin("llvm-objdump", repo=ROOT)
    if not clang or not objdump:
        sys.exit("Install the hermetic toolchain or set ANDROID_NDK_HOME to the Android NDK 28.2.13676358 directory.")
    env=os.environ.copy()
    py = _kernel_python()
    cmake = tc.find_cmake(repo=ROOT, env=env)
    ninja = tc.find_ninja(repo=ROOT, env=env)
    dtc = tc.find_dtc(repo=ROOT, env=env)
    tool_dirs = [str(p.parent) for p in (py, clang, cmake, ninja, dtc) if p is not None]
    env.update(PATH=os.pathsep.join([*dict.fromkeys(tool_dirs), env.get("PATH", "")]),
               CMAKE_POLICY_VERSION_MINIMUM="3.5")
    def run(*args):
        subprocess.run(args,env=env,check=True)
    stock=Path(os.environ.get("VIOLET_STOCK_BOOT",FACTORY/"boot.img")).resolve()
    if target=="moto" and not stock.is_file():
        sys.exit("Set VIOLET_STOCK_BOOT to the XT2163DL factory boot.img (see README).")
    src=out/"upstream"
    source(KERNEL,src)
    source(DTC,BUILD/DTC[0])
    bear=BEARSSL
    source(bear,BUILD/bear[0])
    if target == "moto":
        supplicant = ("wpa_supplicant-2.11", "https://w1.fi/releases/wpa_supplicant-2.11.tar.gz",
                      "912ea06f74e30a8e36fbb68064d6cdff218d8d591db0fc5d75dee6c81ac7fc0a")
        source(supplicant, BUILD/supplicant[0])
        lwip = ("lwip-STABLE-2_2_1_RELEASE", "https://codeload.github.com/lwip-tcpip/lwip/tar.gz/refs/tags/STABLE-2_2_1_RELEASE",
                "ce0b7461c0ad9602c376f0bf07c5eb7253b48c7bf66f011c6bf3e2a96731c539")
        source(lwip, BUILD/lwip[0])
    board=PORT/"board"
    plat=src/"src/plat/ellis"
    plat.mkdir(exist_ok=True)
    run(py,board/"gic-single-core.py",src)
    for name in ["config.cmake","kernel-overlay.dts","moto-radio-memory.dts"]:
        update(plat/name,(board/name).read_bytes())
    wifi = plat / "wifi"
    wifi.mkdir(exist_ok=True)
    update(wifi/"monitor.S", (board/"wifi/monitor.S").read_bytes())
    includes = src / "include/arch/arm/arch/object/ellis_wifi"
    includes.mkdir(exist_ok=True)
    for name in ("table.h", "invoke.h"):
        update(includes/name, (board/"wifi"/name).read_bytes())
    # The window policy runs in the supervisor now; drop the copy an older build left.
    (includes/"windows.h").unlink(missing_ok=True)
    patch = board / "wifi/aarch32.patch"
    # Idempotent for both a clean pinned source and an already-patched build.
    if subprocess.run(["git", "apply", "--reverse", "--check", patch], cwd=src,
                      stderr=subprocess.DEVNULL).returncode:
        subprocess.run(["git", "apply", patch], cwd=src, check=True)
    constants=Path("sel4/plat/api/constants.h")
    headers=src/"libsel4/sel4_plat_include"
    (headers/"ellis"/constants).parent.mkdir(parents=True,exist_ok=True)
    update(headers/"ellis"/constants,(headers/"imx8mm-evk"/constants).read_bytes())
    if target=="qemu":
        update(plat/"factory-base.dts",(board/"qemu.dts").read_bytes())
        run(dtc or "dtc","-q","-I","dts","-O","dtb","-o",out/"handoff.dtb",board/"qemu.dts")
    else:
        from phone_image import factory_dtb
        update(out/"base.dtb",factory_dtb(stock.read_bytes()))
        factory_dts = subprocess.check_output([dtc or "dtc","-q","-I","dtb","-O","dts",out/"base.dtb"])
        controller = b"\n\tinterrupt-controller@0c000000 {"
        labelled = b"\n\tgic: " + controller.lstrip()
        # dtc 1.8 restores labels from __symbols__ when it decompiles, so the node already carries gic:.
        if factory_dts.count(labelled) != 1:
            if factory_dts.count(controller) != 1:
                sys.exit("Expected one Ellis GIC node in the factory device tree.")
            factory_dts = factory_dts.replace(controller, labelled)
        update(plat/"factory-base.dts", factory_dts)
    # Every difference from the pinned upstream source is listed in delta.json
    # (delta.py, README.md); an unlisted one stops the build here.
    sys.path.insert(0,str(Path(__file__).resolve().parent))
    import delta
    # The handset's base device tree comes from the factory image: pinned by that image's hash.
    derived=None if target=="qemu" else delta.handset_base(hashlib.sha256(stock.read_bytes()).hexdigest(),(plat/"factory-base.dts").read_bytes())
    delta.enforce_tree(src,BUILD/"downloads"/(KERNEL[0]+".tar.gz"),derived)
    kernel=out/"kernel"
    run(cmake or "cmake","-GNinja","-S",src,"-B",kernel,"-DCMAKE_TOOLCHAIN_FILE="+str(src/"llvm.cmake"),
        "-DTRIPLE=arm-none-eabi","-DPYTHON3="+str(py),"-DKernelPlatform=ellis",
        "-DVioletQemuBoard="+("ON" if target=="qemu" else "OFF"),"-DKernelSel4Arch=aarch32","-DKernelIsMCS="+("ON" if os.environ.get("VIOLET_MCS")=="1" else "OFF"),"-DKernelPrinting=OFF",
        "-DKernelDebugBuild=OFF","-DKernelVerificationBuild=OFF","-DKernelArmExportVCNTUser=ON",
        # MCS (VIOLET_MCS=1): scheduling contexts give the app in front a budget
        # above the services (docs/8ms-frame-pipeline-rfc.md). Off by default:
        # with it, Home crashes at start in QEMU once PR #26's Wi-Fi changes are in.
        # The Open Runtime programs the physical timer (PPI 30) to wake itself,
        # so it can block between events (docs/8ms-frame-pipeline-rfc.md).
        "-DKernelArmExportPTMRUser=ON",
        # VIOLET_CORES=4: cores 0-3 of cluster 0 (the kernel numbers cores by
        # MPIDR's low byte, so the second cluster would alias the first). One
        # by default: with four and without MCS, Wi-Fi's rail start fails on
        # the handset (docs/8ms-frame-pipeline-rfc.md).
        "-DKernelMaxNumNodes="+os.environ.get("VIOLET_CORES","1"),
        # Linux ARM programs read their thread pointer from TPIDRURO; the Open Runtime sets it.
        "-DKernelArmTLSReg=tpidruro")
    # The configuration differs from the nearest verified one exactly as delta.json says.
    delta.enforce_configuration((kernel/"CMakeCache.txt").read_text(),BUILD/"downloads"/(KERNEL[0]+".tar.gz"))
    generated=["include/sel4/"+f for f in ["shared_types_gen.h","syscall.h","invocation.h"]]
    generated+=["include/interfaces/sel4_client.h","arch_include/arm/sel4/arch/invocation.h",
                "sel4_arch_include/aarch32/sel4/sel4_arch/invocation.h",
                "sel4_arch_include/aarch32/sel4/sel4_arch/types_gen.h"]
    run(ninja or "ninja","-C",kernel,"kernel.elf",*["libsel4/"+f for f in generated])
    # Only the secure-monitor stubs delta.json lists may contain an SMC instruction.
    delta.enforce_smc(subprocess.check_output([objdump,"-d",kernel/"kernel.elf"],text=True))
    run(py,PORT/"loader/build.py",target,stock)

if __name__=="__main__":
    main()
