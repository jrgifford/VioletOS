.DEFAULT_GOAL := moto
.PHONY: build moto moto32 emulator emulator32 qemu-image qemu32-image test-emulator sim setup
PYTHON ?= python3
VENV := build/sel4/venv
# AArch64 is the default architecture (image/packages/violet_arch.py). The
# handset (targets/moto-g-pure/build64.py, README "AArch64 boot path"):
# build/sel4/moto-aarch64/boot.img for boot_b. Local only.
build: moto
moto: setup
	$(PYTHON) tools/build_sel4.py moto
.PHONY: moto64
moto64: moto
# The 32-bit (AArch32) handset image, build/sel4/moto/boot.img.
moto32: setup
	$(PYTHON) tools/build_sel4.py moto32
# The open apps' C libraries for each architecture's C programs.
MUSL32 := build/open-toolchain/sysroot/lib/libc.a
$(MUSL32):
	VIOLET_ARCH=aarch32 $(PYTHON) tools/build_python.py musl
MUSL64 := build/open-toolchain/aarch64/sysroot/lib/libc.a
$(MUSL64):
	VIOLET_ARCH=aarch64 $(PYTHON) tools/build_python.py musl
# The VioletOS system for AArch64 QEMU (targets/qemu64/stack.py): its kernel,
# supervisor, services and apps, with verified boot, in build/sel4/qemu-aarch64.
qemu-image: setup $(MUSL64)
	$(PYTHON) tools/build_sel4.py qemu
# The 32-bit (AArch32) QEMU system, build/sel4/qemu.
qemu32-image: setup
	$(PYTHON) tools/build_sel4.py qemu32
# The AArch64 bring-up image alone (targets/qemu64/README.md): kernel and entry stub.
.PHONY: qemu64-image qemu64
qemu64-image: setup
	$(PYTHON) tools/build_sel4.py qemu64
qemu64: qemu64-image
	$(PYTHON) targets/qemu64/run.py --expect
setup: $(VENV)/.deps
$(VENV)/.deps: tools/requirements-sel4.txt
	@PY=$$( $(PYTHON) -c 'import glob, os, shutil, subprocess, sys; cands = [sys.executable] + [shutil.which(n) for n in ("python3.13","python3.12","python3.11","python3.10")] + sorted(glob.glob("/opt/homebrew/opt/python@3.*/bin/python3.*")) + sorted(glob.glob(os.path.expanduser("~/.local/share/uv/python/cpython-3.1*/bin/python3.*"))); \
ok = next((c for c in cands if c and os.path.exists(c) and subprocess.run([c,"-c","import sys; raise SystemExit(0 if sys.version_info >= (3,10) else 1)"]).returncode == 0), ""); \
print(ok)' ); \
	test -n "$$PY" || { echo "Error: Python >= 3.10 is required for tools/requirements-sel4.txt (zopfli>=0.4.0)" >&2; exit 1; }; \
	if ! $(VENV)/bin/python -c 'import sys, zopfli, yaml, jinja2, jsonschema, lxml, pyfdt; raise SystemExit(0 if sys.version_info >= (3,10) else 1)' 2>/dev/null; then \
		rm -rf $(VENV); \
		"$$PY" -m venv $(VENV); \
		$(VENV)/bin/python -m pip install -q -r $<; \
	fi
	touch $@
build/sel4/viewer: tools/emulator/viewer.c
	mkdir -p $(@D)
	$(CC) $(VIEWER_FLAGS) -std=c11 -O2 -Wall -Wextra $(shell sdl2-config --cflags) $< -o $@ $(shell sdl2-config --libs) $(VIEWER_LIBS)
VIEWER := build/sel4/viewer
ifeq ($(shell uname -s),Darwin)
VIEWER_FLAGS := -x objective-c
# viewer.c sets the Dock icon with AppKit; link it explicitly, since sdl2-config
# --libs names no frameworks for a shared SDL2 such as Homebrew's.
VIEWER_LIBS := -framework AppKit -framework Foundation
VIEWER := build/sel4/VioletOS.app/Contents/MacOS/viewer
$(VIEWER): build/sel4/viewer tools/emulator/Info.plist tools/emulator/VioletOS.icns
	mkdir -p $(@D)
	mkdir -p build/sel4/VioletOS.app/Contents/Resources
	cp tools/emulator/Info.plist build/sel4/VioletOS.app/Contents/
	cp tools/emulator/VioletOS.icns build/sel4/VioletOS.app/Contents/Resources/
	cp $< $@
endif
emulator: qemu-image $(VIEWER)
	$(PYTHON) tools/run.py $(VIEWER)
# The phone in a window on this Mac, like a simulator: the emulator with the handset's look
# (the band printed over the app, Elfenbein by default). Homebrew's qemu and sdl2 on PATH.
# What it cannot show: the GPU, the fingerprint reader, vibration, the phone's own speed.
.PHONY: phone
phone: export VIOLET_PHONE_BAND=1
phone: export PATH := /opt/homebrew/bin:$(PATH)
phone:
	$(MAKE) qemu-image $(VIEWER)
	$(PYTHON) tools/run.py $(VIEWER)
emulator32: qemu32-image $(VIEWER)
	VIOLET_ARCH=aarch32 $(PYTHON) tools/run.py $(VIEWER)
test-emulator: qemu-image
	@set -e; for mode in normal delayed drop-before drop-after stuck setup reset1 reset2; do \
	  $(PYTHON) targets/qemu/test_guest.py --spi $$mode --watchdog-enabled; \
	done
build/simulator: src/screen.c src/screen.h src/glyphs.h targets/mac-simulator/simulator.c
	mkdir -p $(@D)
	$(CC) -std=c11 -O2 -Wall -Wextra $(shell sdl2-config --cflags) -Isrc src/screen.c targets/mac-simulator/simulator.c -o $@ $(shell sdl2-config --libs)
sim: build/simulator
	./build/simulator

.PHONY: test-isolation component
test-isolation: setup
	VIOLET_TEST_ISOLATION=1 $(PYTHON) tools/build_sel4.py qemu32
	@set -e; for region in touch storage dma scanout peer radio radio-dma; do \
	  $(PYTHON) targets/qemu/test_guest.py --probe $$region; \
	done

component: setup
	@test -n "$(NAME)" || (echo "Set NAME to the component name"; exit 1)
	VIOLET_COMPONENT_ONLY="$(NAME)" $(PYTHON) tools/build_sel4.py qemu32

.PHONY: test-audio
test-audio: setup
	VIOLET_OPEN_EXTRA_APPS=$(abspath targets/qemu/open-test-apps) $(PYTHON) tools/build_sel4.py qemu32
	$(PYTHON) targets/qemu/test_audio.py

# The test programs (Rust, C, Go, Python) live in targets/qemu/open-test-apps
# and go into this image only; they show up on Home as extra icons.
.PHONY: test-open
test-open: setup
	VIOLET_OPEN_EXTRA_APPS=$(abspath targets/qemu/open-test-apps) $(PYTHON) tools/build_sel4.py qemu32
	$(PYTHON) targets/qemu/test_open.py

.PHONY: test-memory
test-memory: setup
	VIOLET_OPEN_EXTRA_APPS=$(abspath targets/qemu/memory-test-apps) $(PYTHON) tools/build_sel4.py qemu32
	$(PYTHON) targets/qemu/test_memory.py

# Radio's socket code against lwIP itself, on the host (local, not in CI: it
# needs lwIP's source, which an image build downloads). A second.
LWIP_SRC ?= build/sel4/lwip-STABLE-2_2_1_RELEASE/src
# Fogona's native WireGuard packet/routing edge, exercised against the same
# pinned lwIP including IPv6 (to check the blocked native cellular path).
.PHONY: test-vpn-lwip
test-vpn-lwip:
	@test -f $(LWIP_SRC)/core/tcp.c || { echo "no lwIP source at $(LWIP_SRC): build an image first, or set LWIP_SRC"; exit 1; }
	@mkdir -p build/tests/netcaps
	cc -std=gnu11 -O1 -w -DFOGONA_CELL_IPV6 -DVIOLET_FOGONA_WIDE_SOCKETS -DVIOLET_NATIVE_VPN -DVIOLET_VPN_HOST_TEST -DMEM_ALIGNMENT=8 -I targets/moto-g-pure/ip -I $(LWIP_SRC)/include -I $(LWIP_SRC) $(addprefix targets/moto-g-pure/ip/,test/real/test_vpn.c vpn_netif.c cell_netif.c clat464.c dns_ext.c) $(addprefix $(LWIP_SRC)/core/,init.c def.c inet_chksum.c ip.c mem.c memp.c netif.c pbuf.c sys.c tcp.c tcp_in.c tcp_out.c timeouts.c udp.c ipv4/acd.c ipv4/dhcp.c ipv4/etharp.c ipv4/icmp.c ipv4/ip4.c ipv4/ip4_addr.c ipv6/icmp6.c ipv6/ip6.c ipv6/ip6_addr.c ipv6/ip6_frag.c ipv6/inet6.c ipv6/nd6.c) $(LWIP_SRC)/netif/ethernet.c -o build/tests/netcaps/vpn_lwip
	build/tests/netcaps/vpn_lwip
	build/tests/netcaps/vpn_lwip restart

.PHONY: test-net-lwip
test-net-lwip: test-vpn-lwip
	@test -f $(LWIP_SRC)/core/tcp.c || { echo "no lwIP source at $(LWIP_SRC): build an image first, or set LWIP_SRC"; exit 1; }
	@mkdir -p build/tests/netcaps
	cc -std=gnu11 -O1 -w -I targets/moto-g-pure/ip/test/real -I targets/moto-g-pure/ip -I $(LWIP_SRC)/include targets/moto-g-pure/ip/test/real/test_lwip.c $(addprefix $(LWIP_SRC)/core/,def.c dns.c inet_chksum.c init.c ip.c mem.c memp.c netif.c pbuf.c tcp.c tcp_in.c tcp_out.c timeouts.c udp.c ipv4/acd.c ipv4/dhcp.c ipv4/etharp.c ipv4/icmp.c ipv4/ip4.c ipv4/ip4_addr.c) $(LWIP_SRC)/netif/ethernet.c -o build/tests/netcaps/sockets_lwip
	build/tests/netcaps/sockets_lwip
	cc -DVIOLET_WIDE_SOCKETS -std=gnu11 -O1 -w -I targets/moto-g-pure/ip/test/real -I targets/moto-g-pure/ip -I $(LWIP_SRC)/include targets/moto-g-pure/ip/test/real/test_lwip.c $(addprefix $(LWIP_SRC)/core/,def.c dns.c inet_chksum.c init.c ip.c mem.c memp.c netif.c pbuf.c tcp.c tcp_in.c tcp_out.c timeouts.c udp.c ipv4/acd.c ipv4/dhcp.c ipv4/etharp.c ipv4/icmp.c ipv4/ip4.c ipv4/ip4_addr.c) $(LWIP_SRC)/netif/ethernet.c -o build/tests/netcaps/sockets_lwip_wide
	build/tests/netcaps/sockets_lwip_wide
	cc -DVIOLET_WIDE_SOCKETS -DVIOLET_FOGONA_WIDE_SOCKETS -std=gnu11 -O1 -w -I targets/moto-g-pure/ip/test/real -I targets/moto-g-pure/ip -I $(LWIP_SRC)/include targets/moto-g-pure/ip/test/real/test_lwip.c $(addprefix $(LWIP_SRC)/core/,def.c dns.c inet_chksum.c init.c ip.c mem.c memp.c netif.c pbuf.c tcp.c tcp_in.c tcp_out.c timeouts.c udp.c ipv4/acd.c ipv4/dhcp.c ipv4/etharp.c ipv4/icmp.c ipv4/ip4.c ipv4/ip4_addr.c) $(LWIP_SRC)/netif/ethernet.c -o build/tests/netcaps/sockets_lwip_fogona
	build/tests/netcaps/sockets_lwip_fogona

# Radio's TLS client against a TLS server on this Mac's loopback (local, not in
# CI: it needs BearSSL's source, which an image build downloads). Seconds.
.PHONY: test-radio-tls
test-radio-tls:
	python3 services/radio/test_tls.py

.PHONY: test-ladybird
test-ladybird: qemu-image
	$(PYTHON) targets/qemu/test_ladybird.py

.PHONY: test-wifi-app
test-wifi-app: qemu32-image
	$(PYTHON) targets/qemu/test_wifi_app.py

# The voice agent: QR pairing, an encrypted install that survives a restart, reconnect
# and unpair, with the real Mac app (companion/mac) and a local relay.
test-agent:
	VIOLET_AGENT_RELAY=http://violet-relay.test VIOLET_AGENT_STUN=violet-relay.test:3478 VIOLET_OPEN_NO_PYTHON=1 $(MAKE) qemu32-image
	$(PYTHON) targets/qemu/test_agent.py

# Violet voice server end to end (needs Codex signed in and companion/mac/voice/setup.sh).
test-voice:
	VIOLET_AGENT_RELAY=http://violet-relay.test VIOLET_AGENT_STUN=violet-relay.test:3478 VIOLET_OPEN_NO_PYTHON=1 $(MAKE) qemu32-image
	$(PYTHON) targets/qemu/test_voice.py

# Uses the downloaded Mac app and its installed models. Runs locally only.
LOCOMO_APP ?= /Applications/Locomo Music.app
.PHONY: test-locomo
test-locomo:
	VIOLET_AGENT_RELAY=http://violet-relay.test VIOLET_AGENT_STUN=off VIOLET_OPEN_SKIP=ladybird VIOLET_OPEN_NO_PYTHON=1 $(MAKE) qemu32-image
	$(PYTHON) targets/qemu/test_locomo.py "$(LOCOMO_APP)"

.PHONY: test-open-apps
test-open-apps: qemu-image
	$(PYTHON) targets/qemu/test_open_apps.py

# Host unit tests (CI): each test finishes in well under a second.
HOST_CARGO ?= $(or $(shell command -v cargo),$(dir $(HOST_RUSTC))cargo)

.PHONY: test-unit
test-unit:
	@mkdir -p build/tests
	HOST_RUSTC="$(HOST_RUSTC)" HOST_CARGO="$(HOST_CARGO)" PYTHON="$(PYTHON)" CC="$(CC)" $(PYTHON) tools/run_unit_tests.py

# Storage on the host, longer than CI's run (local, about a minute): more
# power-cut images per cut point and more random operations against the model.
.PHONY: test-storage-long
test-storage-long:
	@mkdir -p build/tests/storage
	"$(HOST_RUSTC)" --edition=2021 --test -O --cfg fogona_migration services/storage/tests/host.rs -o build/tests/storage/host
	STORAGE_CRASH_SEEDS=8 VIOLETFS_FUZZ_ITERS=400 build/tests/storage/host

# Package signatures at boot (local, not in CI): staged catalogs with a
# patched, unsigned or foreign-signed Radio must not boot.
.PHONY: test-packages
test-packages: qemu32-image
	$(PYTHON) system/package-manager/test_signed_boot.py

# The boot image's version floor only shows with a component above version 1
# (local, not in CI): build an image whose Radio is version 2, run the same
# suite against it, then build the normal image again.
.PHONY: test-packages-floor
test-packages-floor: setup
	VIOLET_PACKAGE_VERSIONS=radio=2 $(PYTHON) tools/build_sel4.py qemu32
	$(PYTHON) system/package-manager/test_signed_boot.py; status=$$?; $(PYTHON) tools/build_sel4.py qemu32 && exit $$status

# The one QEMU end-to-end test of the local loop (not in CI): what needs the
# real kernel, MMU or boot path. One image (system version 2, a test CA for
# its update server, musl's loader and the ABI, W^X and policy test apps) and
# two boots through tools/ota_boot.py's model bootloader: the Linux ABI, W^X
# on real page tables and the policy through the real dispatch, a signed
# update staged in slot B; then B as a trial, marked successful. The normal
# image is built again afterwards. See targets/qemu/test_system.py and
# docs/test-map.md.
SYSTEM_TEST_APPS = $(abspath targets/qemu/abi-test-apps):$(abspath targets/qemu/wx-test-apps):$(abspath targets/qemu/policy-test-apps)
SYSTEM_TEST_ENV = VIOLET_SYSTEM_VERSION=2 VIOLET_UPDATE_URL=https://updates.violet.test/latest.vota VIOLET_OPEN_LDSO=1 VIOLET_OPEN_EXTRA_APPS=$(SYSTEM_TEST_APPS)
# The AArch64 system (the default; test_system.py): verified boot refusing a
# changed kernel, a changed root task and an old version (four short boots),
# then one boot through the kernel, supervisor, services, /data, the Open
# Runtime and its policy, Home, and 64-bit programs (signals, posix_spawn,
# fork, the 47-bit layout, the timekeeper's timer).
.PHONY: test-system test-system32
test-system: qemu-image
	$(PYTHON) targets/qemu/test_system.py
# The 32-bit system's test, as below.
# Both policy-test apps run main.py inside the AArch32 guest.
PYTHON32 := build/open-toolchain/python-root/bin/python3
# Check the recipe stamp even when a cached interpreter is newer than this checkout.
.PHONY: $(PYTHON32)
$(PYTHON32): $(MUSL32)
	VIOLET_ARCH=aarch32 $(PYTHON) tools/build_python.py ensure

test-system32: setup $(PYTHON32)
	@mkdir -p build/tests/abi
	# One shell line: whatever step fails (the image build, the loader check
	# or QEMU), the normal image is built again, so no later run boots the
	# image that trusts the test update CA.
	$(SYSTEM_TEST_ENV) VIOLET_UPDATE_TEST_ROOT=$$($(PYTHON) targets/qemu/test_system.py --prepare) $(PYTHON) tools/build_sel4.py qemu32 \
	  && "$(HOST_RUSTC)" --edition=2021 --test -O runtime/open/tests/abi_host.rs -o build/tests/abi/host \
	  && VIOLET_ABI_REQUIRE_LIBC=1 build/tests/abi/host the_shipped_loader \
	  && $(PYTHON) targets/qemu/test_system.py --arch aarch32; \
	  status=$$?; $(PYTHON) tools/build_sel4.py qemu32 && exit $$status

# Host integration tests (seconds; also run by test-unit, so by CI): the
# shipped sources of the Open Runtime, Storage, Power and the package
# manager built for this machine and joined by in-memory fakes of the kernel
# and hardware edges. See tests/integration/README.md.
.PHONY: test-integration
test-integration:
	HOST_RUSTC="$(HOST_RUSTC)" PYTHON="$(PYTHON)" tests/integration/run.sh

# The local loop, everything to run before pushing: the host unit tests
# (with the integration tests), the AArch64 end-to-end test, the two QEMU
# tests CI runs (on the AArch64 image test-system built), then the 32-bit
# system's end-to-end test, which leaves the normal 32-bit image behind.
.PHONY: test-local
test-local:
	$(MAKE) test-unit
	$(MAKE) test-system
	$(MAKE) test-ci
	$(MAKE) test-system32

# The QEMU tests CI runs: one boot of the supervisor and its services (touch,
# the watchdog, Home answering a tap), then Home, Settings and Music across
# two boots (a setting kept in /data across the restart).
.PHONY: test-ci
# One QEMU test: its first boot also makes test_guest.py --spi normal
# --watchdog-enabled's checks (Home answers a tap, the watchdog, Touch's faults).
test-ci: qemu-image
	OPEN_FORCE_OFFLINE=1 $(PYTHON) targets/qemu/test_open_apps.py

.PHONY: test-moto-diagnostics
test-moto-diagnostics: moto32 qemu32-image
	python3 targets/moto-g-pure/test_boot.py --diagnostics-trial confirm
	python3 targets/moto-g-pure/test_boot.py --diagnostics-trial fault
	python3 targets/moto-g-pure/test_boot.py --diagnostics-trial timeout

.PHONY: test-moto-ui
test-moto-ui: moto32 qemu32-image
	$(PYTHON) targets/moto-g-pure/test_boot.py
	$(PYTHON) targets/moto-g-pure/test_boot.py --stall-services
	$(PYTHON) targets/moto-g-pure/test_ui.py

.PHONY: moto-debug
moto-debug: build/moto-debug
	@$<

build/moto-debug: services/usb-diagnostics/host/moto_debug.c
	@mkdir -p build
	$(CC) -Wall -Wextra -Werror -std=c11 $< $$(pkg-config --cflags --libs libusb-1.0) -o $@

.PHONY: test-moto-radio
MOTO_WIFI_STOCK ?= build/xt2163dl/S3RHS32.20-42-13-2-3-2/stock/wifi
HOST_RUSTC ?= $(or $(shell command -v rustc),build/spike1/rustup/toolchains/1.91.1-aarch64-apple-darwin/bin/rustc)
test-moto-radio: moto32
	HOST_RUSTC="$(HOST_RUSTC)" $(PYTHON) targets/moto-g-pure/test_supplicant.py
	"$(HOST_RUSTC)" --edition=2021 --test targets/moto-g-pure/test_history.rs -o build/sel4/moto/test-history
	build/sel4/moto/test-history
	$(CC) -std=c11 -Wall -Wextra -Werror targets/moto-g-pure/test_radio_memory.c -o build/sel4/moto/test-radio-memory
	build/sel4/moto/test-radio-memory
	VIOLET_TEST_WIFI_BUNDLE="$(abspath build/sel4/moto/wifi-firmware.bin)" VIOLET_TEST_WLAN_IMAGE="$(abspath $(MOTO_WIFI_STOCK)/WIFI_RAM_CODE_soc1_0_1_1.bin)" "$(HOST_RUSTC)" --edition=2021 --test targets/moto-g-pure/test_radio.rs -o build/sel4/moto/test-radio
	build/sel4/moto/test-radio

# The handset's WPA2 client (hostap plus targets/moto-g-pure/supplicant.c)
# against an independent authenticator, with and without 802.11w. Local, not
# in CI: it needs hostap's sources (kept by `make moto`, or fetched here).
HOSTAP := wpa_supplicant-2.11
HOSTAP_SHA256 := 912ea06f74e30a8e36fbb68064d6cdff218d8d591db0fc5d75dee6c81ac7fc0a
build/sel4/$(HOSTAP)/src/rsn_supp/wpa.c:
	@mkdir -p build/sel4/downloads
	curl -fL https://w1.fi/releases/$(HOSTAP).tar.gz -o build/sel4/downloads/$(HOSTAP).tar.gz
	echo "$(HOSTAP_SHA256)  build/sel4/downloads/$(HOSTAP).tar.gz" | shasum -a 256 -c - || { rm -f build/sel4/downloads/$(HOSTAP).tar.gz; exit 1; }
	tar -xzf build/sel4/downloads/$(HOSTAP).tar.gz -C build/sel4

.PHONY: test-wpa
test-wpa: build/sel4/$(HOSTAP)/src/rsn_supp/wpa.c
	HOST_RUSTC="$(HOST_RUSTC)" python3 targets/moto-g-pure/test_supplicant.py

# WPA3-Personal SAE (targets/moto-g-pure/sae.rs) against hostap's own SAE on
# OpenSSL 3 as the access point, anti-clogging tokens included (local, not CI;
# a few seconds). Needs Homebrew's openssl@3 or OPENSSL_PREFIX.
OPENSSL_PREFIX ?= $(or $(shell brew --prefix openssl@3 2>/dev/null),/opt/homebrew/opt/openssl@3)
SAE_REF := common/sae common/dragonfly crypto/crypto_openssl crypto/sha256-prf crypto/sha256-kdf crypto/dh_groups utils/common utils/wpabuf utils/wpa_debug utils/os_unix ap/comeback_token
SAE_REF_FLAGS := -O1 -DCONFIG_SAE -DCONFIG_ECC -DCONFIG_SHA256 -DCONFIG_NO_RANDOM_POOL -DCONFIG_NO_STDOUT_DEBUG -Ibuild/sel4/$(HOSTAP)/src -Ibuild/sel4/$(HOSTAP)/src/utils -I$(OPENSSL_PREFIX)/include
.PHONY: test-sae
test-sae: build/sel4/$(HOSTAP)/src/rsn_supp/wpa.c
	@mkdir -p build/tests/bt-wifi/sae-hostap
	for f in $(SAE_REF); do cc $(SAE_REF_FLAGS) -w -c build/sel4/$(HOSTAP)/src/$$f.c -o build/tests/bt-wifi/sae-hostap/$$(basename $$f).o || exit 1; done
	cc $(SAE_REF_FLAGS) -Wall -c targets/moto-g-pure/test_sae_hostap.c -o build/tests/bt-wifi/sae-hostap/harness.o
	ar rcs build/tests/bt-wifi/sae-hostap/libsaeref.a build/tests/bt-wifi/sae-hostap/*.o
	"$(HOST_RUSTC)" --edition=2021 --test -O --cfg hostap targets/moto-g-pure/test_sae.rs -L build/tests/bt-wifi/sae-hostap -l static=saeref -L $(OPENSSL_PREFIX)/lib -l crypto -o build/tests/bt-wifi/sae-hostap/sae
	build/tests/bt-wifi/sae-hostap/sae

.PHONY: test-moto-ip-live
test-moto-ip-live: moto32
	$(PYTHON) targets/moto-g-pure/test_ip_live.py

# A Mac bitchat peer for over-the-air tests of apps/open/bitchat. macOS keeps
# its Bluetooth grant across rebuilds while it is signed with one identity:
# BITCHAT_PEER_IDENTITY, by default the first Apple Development identity (else ad hoc).
.PHONY: bitchat-peer
bitchat-peer: build/BitchatPeer.app/Contents/MacOS/bitchat-peer
build/BitchatPeer.app/Contents/MacOS/bitchat-peer: tools/bitchat-peer/main.swift tools/bitchat-peer/Info.plist
	@mkdir -p $(@D)
	cp tools/bitchat-peer/Info.plist build/BitchatPeer.app/Contents/Info.plist
	swiftc -O $< -o $@
	codesign --force -s "$${BITCHAT_PEER_IDENTITY:-$$(security find-identity -v -p codesigning | awk -F'"' '/Apple Development/{print $$2; exit}')}" build/BitchatPeer.app 2>/dev/null || codesign --force -s - build/BitchatPeer.app

build/moto-package: services/usb-diagnostics/host/moto_package.c
	@mkdir -p build
	$(CC) -Wall -Wextra -Werror -std=c11 $< $$(pkg-config --cflags --libs libusb-1.0) -o $@

.PHONY: moto-component
moto-component: setup
	@test -n "$(NAME)" || (echo "Set NAME to the Moto component (e.g. radio)"; exit 1)
	VIOLET_COMPONENT_ONLY="$(NAME)" $(PYTHON) tools/build_sel4.py moto32

# Violet Shield (docs/violet-shield-poc.md).
SHIELD_PY := build/shield/venv/bin/python
.PHONY: shield-setup shield-train test-shield-unit test-shield test-shield-proxy moto-shield
$(SHIELD_PY):
	$(PYTHON) -m venv build/shield/venv
	$(SHIELD_PY) -m pip install -q torch "transformers>=5.24" sentence-transformers coremltools numpy cryptography pillow
shield-setup: $(SHIELD_PY)
shield-train: $(SHIELD_PY)
	$(SHIELD_PY) tools/shield-trainer/train.py
test-shield-unit: $(SHIELD_PY)
	SHIELD_PYTHON=$(SHIELD_PY) HOST_RUSTC="$(HOST_RUSTC)" targets/qemu/test_shield_unit.sh
test-shield: qemu32-image $(SHIELD_PY)
	$(SHIELD_PY) targets/qemu/test_shield.py
SHIELD_PROXY ?= Mac
test-shield-proxy: qemu32-image
	$(PYTHON) targets/qemu/test_shield_proxy.py "$(SHIELD_PROXY)"
# Moto image with the demo apps for use with the Mac companion.
moto-shield: setup
	VIOLET_OPEN_EXTRA_APPS=$(abspath apps/shield-demo) $(PYTHON) tools/build_sel4.py moto32
# The phone's own enforcement (docs/violet-shield-poc.md): host tests, all run by
# `make test-unit` (targets/qemu/test_shield_host.sh, tests/integration/scenarios/shield.rs).
.PHONY: shield-train-tiny shield-fp-report
# Retrain the on-device scorer (standard library only, about a minute) and regenerate
# runtime/open/scorer_model.rs and the fixtures; commit what changes.
shield-train-tiny:
	python3 tools/shield-trainer/train_tiny.py --real targets/qemu/shield-traces/handset
# False-positive report: replay benign traces through the real policy and scorer.
# TRACES="a.log b.log", REPLAY="--mode strict --added" to change what is measured.
TRACES ?= $(wildcard targets/qemu/shield-traces/benign/*.log)
shield-fp-report:
	HOST_RUSTC="$(HOST_RUSTC)" targets/qemu/test_shield_host.sh replay $(REPLAY) $(TRACES)
.PHONY: showphone
PLATFORM_TOOLS ?= $(HOME)/Library/Android/sdk/platform-tools
showphone: build/moto-debug
	@export PATH="$$PATH:$(PLATFORM_TOOLS)"; \
	fastboot=$$(fastboot devices 2>/dev/null | awk 'NF>=2 {print $$1}'); \
	android=$$(adb devices 2>/dev/null | awk 'NF==2 {print $$1" ("$$2")"}'); \
	violet=$$($< 2>/dev/null >/dev/null && echo answering); \
	echo "Bootloader (fastboot): $${fastboot:-not found}"; \
	echo "Android (adb):         $${android:-not found}"; \
	echo "VioletOS (USB):        $${violet:-not found}"
