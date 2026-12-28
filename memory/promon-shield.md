# Memory — Hay Day on headless Redroid, Promon SHIELD, device spoofing, HTTP-proxy egress

_Updated: 2026-12-28. Workspace: `/home/whipsthellamasass/downloads/redroid`._
_Target: `com.supercell.hayday` 1.74.99 (versionCode 2253). Host: `cachyos-headless`, KVM guest, 8 vCPU (AMD EPYC 9645), ~15 GiB RAM, no GPU, kernel 7.3.6-1-cachyos._

## 0. Working conclusions (read this first)

- **Hay Day 1.74.99 is an ARM-only APK bundle.** APKMirror variant 1: 561.79 MB, base + 34 splits, `arm64-v8a + armeabi-v7a`, min Android 12L (API 32), target API 36. No x86/x86_64 libs. On x86_64 Redroid it needs ARM translation; ERSTT's NDK translation supports **arm64-v8a only**.
- **No Play Integrity / GMS for core gameplay.** Account auth is Supercell ID (email code). APK still declares optional GMS/Finsky hooks (FCM, ads ID, install referrer, Play Billing, `READ_GSERVICES`); support docs mention Google Play account linking for farms. Without GMS: no push, no IAP billing, no Play-account linking; gameplay/Supercell ID should work.
- **Promon SHIELD is real for Hay Day.** Hay Day 1.74.99 appears in iOS SHIELD research (`soilx`, bundle `com.supercell.soil`, SHIELD 1.8.1.4, code identical to Clash of Clans `magicx`). Supercell ships Promon in all major titles; Android samples have a randomized `libshield.so` name (e.g. `libniiblkgocjbb.so` in Brawl Stars). Current Android SHIELD releases are **9.0.1 LTS / 9.2.0** (Sept–Oct 2026); the public 2026 Android bypass affected **7.4.1–9.0.0** and is patched in hardened releases. Assume Hay Day 1.74.99 (Dec 2026) is on a hardened 9.x build until the APK proves otherwise.
- **Root/Magisk/Zygisk/Shamiko is the biggest self-inflicted detection surface.** SHIELD checks root properties/artifacts, watches `/system/bin` etc., detects Xposed/Frida/Substrate maps/ART symbols, scans `/proc/self/maps`, and since v8.2.4 checks `dl_iterate_phdr` hooks. Magisk is currently in the plan only to apply `resetprop` spoofing and then to hide itself with Shamiko — circular. Prefer build-time props + boot args + bind mounts; use Magisk only if a concrete capability requires root.
- **The x86_64 Redroid path has structural tells** independent of props: native-bridge ARM translation (`libndk_translation`, `ro.dalvik.vm.native.bridge`, translated arm64 libs in `/proc/self/maps`), x86_64 kernel (`uname`, `/proc/version`), x86_64 auxv/HWCAP, CMake/ELF arch, and SwiftShader software GPU (`ro.hardware.egl=swiftshader`, GL/Vulkan renderer strings) because the host is headless. Hiding these requires deeper work than `/proc/cpuinfo` + build.prop.
- **Best-evidence approach to hiding remote screen/control:** avoid Android-visible remote tooling entirely on a **stock, locked, non-rooted ARM phone** using **hardware video capture (USB-C DP/HDMI) + hardware HID input**. On Redroid, ws-scrcpy necessarily runs over ADB and software rendering; every software alternative (MediaProjection, accessibility service, VPN, hooks) is something SHIELD or Android 14/15 can observe unless the OS/app is patched.
- **Proxy egress:** use a per-instance transparent sidecar that owns the network namespace. `tun2socks` supports **HTTP CONNECT** upstreams (Basic auth) but **not UDP over HTTP**; plan for DNS and QUIC/UDP leaks. Keep the proxy off the management plane (ADB/ws-scrcpy via SSH/WireGuard) and use **one sticky exit IP per instance/account**.
- **Risk:** Supercell's ToS/Safe & Fair Play explicitly prohibit emulators, automation software, bots, hacks, and mods. Treat account penalties as expected collateral of testing; use disposable accounts, never a main farm.

## 1. Target facts

### 1.1 APK / version data
- Package: `com.supercell.hayday`; version 1.74.99, versionCode 2253; APKMirror upload 2026-12-07; Uptodown lists 1.74.99 XAPK dated 2026-12-26.
- APKMirror variant 1 (`.../hay-day-1-74-99-android-apk-download/`): BUNDLE 33 splits, **561.79 MB** (589,080,682 bytes), `arm64-v8a + armeabi-v7a`, 120–480 dpi, min **Android 12L (API 32)**, target **API 36** (Android 16).
- Other variants:
  - 1.74.99-2: `arm64-v8a + armeabi-v7a`, 480–640 dpi, min Android 7.0.
  - 1.74.99-3: `arm64-v8a` only, 480–640 dpi, min Android 10.
- Filename convention seen: `com.supercell.hayday_1.74.99-2253_2arch_6dpi_25lang_1feat_...apkm` → 2 ABIs, 6 dpi splits, 25 language splits, 1 feature split.
- Uptodown version history (`/android/versions`): 1.74.99 (Android +12L, Dec 26 2026), 1.73.91 (+12L, Dec 11 2026), 1.73.89 (+10, Nov 13 2026), 1.73.81 (+12L, Oct 19 2026), 1.72.86 (+10, Sep 28 2026), 1.72.84 (+10, Aug 22 2026), then 1.71.x/1.70.x/1.69.x back to 1.66.x. Older versions exist if a smaller/different build is needed for A/B tests; all are XAPKs.
- **Supercell support says minimum Android 15** ("OS 15 or higher, 0.5 GB RAM, 800x400") even though manifest minSdk is 32; it also warns a modified OS/custom ROM may not run properly. Reconcile empirically; prefer Android 15 for the target.

### 1.2 GMS / Play Integrity / permissions
- No Play Integrity requirement found; account system is Supercell ID (email verification code).
- Manifest declares optional Google/store permissions: `com.google.android.c2dm.permission.RECEIVE`, `com.google.android.gms.permission.AD_ID`, `com.google.android.finsky.permission.BIND_GET_INSTALL_REFERRER_SERVICE`, `com.google.android.providers.gsf.permission.READ_GSERVICES`, `com.android.vending.BILLING`, `com.android.vending.CHECK_LICENSE`, plus Huawei/Amazon/Samsung entries (`com.huawei.appmarket...`, `com.amazon.privacypass.ATTEST`, `com.samsung.android.mapsagent...`), `com.supercell.id.SHARED_DATA_ACCESS`.
- Features: camera, portrait/landscape, touchscreen/multitouch, Wi-Fi. Permissions include `READ_BASIC_PHONE_STATE`, `ACCESS_WIFI_STATE`, `CHANGE_WIFI_STATE`, `USE_BIOMETRIC`, `USE_FINGERPRINT`, FGS, notifications.
- Supercell support article "Why Was I Logged Out of My Google Play Account?" confirms a farm can be linked to one Google Play account (optional), alongside Supercell ID.
- AOSP/Redroid without GMS should still run the game; expect logcat noise for missing GMS, no push notifications, no IAP, no Play Games linking.

### 1.3 Device-profile corrections (planned Galaxy A16 5G)
- **SM-A166U = Galaxy A16 5G, Exynos 1330 (`s5e8535`)**, not Exynos 1380 (`s5e8835`).
  - 8 cores: **2× Cortex-A78 (up to 2.40 GHz) + 6× Cortex-A55 (up to 2.00 GHz)**; Mali-G68; 4 GB RAM; 2340×1080; 90 Hz; dpi ~386–420 (verify real prop dump).
  - Platform/board/hardware: `s5e8535`; product `a16xsq`; device `a16x`; Android 14 launch; ABI list per Device Info: **arm64-v8a, armeabi-v7a, armeabi** (32-bit supported).
  - Firmware examples: Android 15 `A166USQU2BYED` (One UI 7, bootloader 2, May 2025); Android 16 `A166USQS3CYJ1` (Oct 2025+); latest Android 17 `A166USQUAEZJB` (Nov 2026). The plan's fingerprint/`ro.build.version.release=15` build string needs validation against a real firmware DB.
  - CPUinfo sample in the pasted plan (`CPU part 0xd0b` for all 8 cores) matches neither A78 (`0xd41`) nor A55 (`0xd05`), and lacks the 2+6 topology; do not use it.
  - Plan's display args `2340x1080` are landscape; a real phone's natural resolution is `1080x2340` portrait. Check Redroid's width/height semantics and actual density.
- The plan's assertion that real SM-A166U `ro.product.cpu.abilist` should be `x86_64,arm64-v8a` is wrong for spoofing a real phone (and including `x86_64` is itself an emulator tell). ERSTT README suggests dropping 32-bit ABIs for stability with arm64-only translation; that conflicts with matching a real A16. Decide which signal matters more and test.
- Other Android props must be internally consistent across `/system`, `/system_ext`, `/vendor`, `/product`, and `ro.product.<partition>.*` overrides — simple global `sed` on build.prop risks ambiguity from duplicate keys and first-wins property service semantics.

### 1.4 Terms / risk
- Supercell Terms of Service prohibit, directly or indirectly, "cheats, exploits, automation software, emulators, bots, hacks, mods or any unauthorized third-party software designed to modify or interfere with the Service".
- Support pages: "We consider 'bot' and 'mod' usage ... cheating"; "Supercell regularly checks behaviors that can give players unfair advantages, including use of unsupported third party software"; account penalties include suspension/closure. Emulator use may expose an account to enforcement even without macros/modding.
- Keep experiments on throwaway accounts; no in-app purchases on test devices.

## 2. Promon SHIELD — what the sources tell us

### 2.1 Presence and versions
- **Supercell uses Promon SHIELD across its major games.**
  - iOS research table (Leeksov/ios-promon-research, mirrored on GitHubHelp): Brawl Stars `laserx` SHIELD 1.8.1.1, Clash Royale `scrollx` 1.8.1.2, Boom Beach `reefx` 1.8.1.3, Clash of Clans `magicx` 1.8.1.4, **Hay Day `soilx` (`com.supercell.soil`) 1.74.99, SHIELD 1.8.1.4 (code identical to `magicx`)**, PUBG New State, Raiffeisen.
  - Android: Brawl Stars APK in KiFilterFiberContext/promon-reversal had `lib/arm64-v8a/libniiblkgocjbb.so` = Promon `libshield.so` (randomized name), plus `libg.so`, `libsentry.so`, `libsentry-android.so`, `libfmod.so`.
  - Promon blog (2026-10-05): Android releases **9.0.1 LTS** (stable) and **9.2.0** (current) hardened; a researcher's Shield-removal bypass affected limited configs/versions and is fixed in those releases.
  - 0xd4000001 research (2026-10-05) says the bypass applies mostly to **Promon 7.4.1–9.0.0**, was patched in 9.0.1, and is explicitly not a remote exploit — local repackaging on a rooted device with manual RE + custom tooling.
  - Promon SHIELD 7.0 (Sep 2024) changelog: improved root detection, better cloud-emulator detection, faster/more accurate **ADB status detection**, stronger hooking-framework detection.
- **Action:** inspect the Hay Day 1.74.99 Android APK for randomized large `lib*.so`, Promon assets (`assets/<random>.dat` in 2026 versions; older `config-encrypt.txt`, `mapping.bin`, `pbi.bin`), JNI string/constant initializers, and APKiD PromonShield signature. Do not assume the iOS 1.8.1.4 version maps to the Android SHIELD version.

### 2.2 Android checks — older generation (2018 DIMVA paper + Brawl Stars teardown)
Historical but useful baseline (exact Hay Day 1.74.99 config is unknown):

- **System-property checks** (Brawl Stars / Promon Android generation):
  - Emulator/VM: `ro.kernel.qemu`, `ro.build.version.sdk`, `ro.product.manufacturer`, `ro.product.device`, `ro.product.model`, `ro.product.vendor.model`, `ro.hardware`, `ro.product.cpu.abi`, `persist.sys.chromeos_channel`, `ro.boot.chromeos_channel`, `ro.host.hardware.gralloc`, `ro.build.version.release`.
  - Root/ADB/debug: `ro.debuggable`, `ro.secure`, `service.adb.root`, `service.adb.tcp.port` (implied by ADB feature), `ro.modversion`, `persist.sys.root_access`, `ro.build.tag`.
  - VMOS/cloud-phone tells: `persist.vmos.setting.show`, `persist.vmos.tool.show`, `ro.vmos.simplest.rom`, `vmos.camera.enable`, `vmprop.wifissid`.
  - `ro.boot.serialno` used in device-binding context (2018 paper: device binding via `Build.SERIAL` and IMEI if permission).
- **Root/magisk artifact files** checked (long list): `/system/xbin/su`, `/system/bin/su` (AWAKE), `/data/local/sbin`, `/bin/daemonsu`, `/bin/su`, `/data/adb/magisk/magisk`, `/data/adb/magisk/busybox`, `/data/data-lib/com.kingroot.RushRoot`, Kingroot/Kingo paths, `/data/data/com.topjohnwu.magisk`, `/data/data/eu.chainfire.supersu`, `/dev/__properties__/u:object_r:supersu_prop:s0`, `/init.supersu.rc`, `/dev/com.koushikdutta.superuser.daemon/`, `/system/addon.d/51-addonsu.sh`, `/system/app/Superuser.apk`, `/system/etc/init.d/99SuperSUDaemon`, `/system/usr/we-need-root/su-backup`, etc.
- **Filesystem watches:** `inotify_add_watch` on `/bin`, `/system/bin`, `/system/xbin`, `/vendor/bin` to catch root tools installed after start.
- **Anti-debug:** forks a child, `prctl(PR_SET_DUMPABLE,1)`, parent sets `PR_SET_PTRACER` to child, child `ptrace(PTRACE_ATTACH)` to parent, then `PR_SET_DUMPABLE=0`; disables JDWP `JdwpState::HandlePacket` in ART. Optionally scans `/proc` for root daemons/processes (2018 paper).
- **APK tamper:** opens installed `base.apk` directly via `openat` syscall and parses APK Signing Block v2 certificate; verifies checksum/hash of shield library; modern versions also check game native libs (2026 post).
- **Anti-hook:** checks loaded libs for `libsubstrate.so`, `libsubstrate-dvm.so`, `libxposed_art.so`, `libFridaGadget.so`; checks ART exported symbols for Xposed hooks (`ArtMethod::EnableXposedHook` variants); memory page integrity checks.
- **Anti-emulator (2018):** crashes app on detection; checks props/artifacts listed above.
- **Anti-screen reader (2018 paper):**
  - Iterates installed apps with accessibility services and checks each against a whitelist (name + signature) from config; if unlisted, app quits. This is the direct detection vector for accessibility-based remote control.
  - Runtime sets `FLAG_SECURE` on the app window to block screenshots and black out MediaProjection/recording content ("black rectangle").
  - Config-dependent; Hay Day's exact enablement unknown until tested.
- **Secure communication:** Promon offers `PromonHttpUrlConnection` with native certificate pinning/client certs; 2018 config assets were `config-encrypt.txt` + `mapping.bin` + `pbi.bin` with white-box AES/RC4/RSA; later versions (2.5.9+) double-wrapped config keys, removed runtime feature toggles (compiled checks in), hardened against the 2018 dNomorp trick (hook `memcpy` and rewrite plaintext config to all-zero checks). Don't rely on 2018 Nomorp.
- **2018 paper's bypasses:** static `sNomorp` (strip libshield, rebuild string/constant tables) and dynamic `dNomorp` (hook malloc/free/memcpy, rewrite decoded config to disable checks). Both are historical; the paper was the reason Promon hardened config handling.

### 2.3 Android checks/behavior — current generation (2026 research on 7.4.1–9.0.0)
From 0xobfuscated's "Promon: Unprotecting Your Favorite Mobile Game" (patched in 9.0.1 LTS/9.2.0):

- **Java/DEX:** strings/constants externalized into native library; Java calls native `getStringByKey(int)` and `initClassByKey(Class, int)` which use JNI reflection to populate static fields; game classes depend on these native initializers (removing libshield breaks app).
- **Encrypted config:** `/assets/<random>.dat`.
- **Packed native libraries:** game lib may be packed with initialization from legacy `DT_INIT` (runs before `.init_array`/`JNI_OnLoad`); decrypts a `DescriptorTable` and code blocks (likely SPECK-32/64 inverse); RWX→RX `mprotect`; stripped section headers since v8; `.init_array` entries "retted" (first 4 bytes overwritten with `RET` = `0xD65F03C0`) except the first real init; uses raw `SVC 0` syscalls for `mprotect`.
- **Trampolines + resolver:** call sites replaced by calls into `.pb` section (PromonResolverFunc with key = trampoline − (call_site+4) and FNV-1a 64-bit hash table lookups) to hide original targets; heavy MBA/control-flow obfuscation.
- **Runtime monitoring:** ticks **`/proc/self/maps`** (memory-mapping monitor) to catch unauthorized libraries; "in-memory loading" (memfd/anon-style mapping without on-disk path) was used by the researcher to avoid filesystem-path artifacts.
- **Hooking detection:** since v8.2.4, anti-hook checks on **`dl_iterate_phdr`** seconds after startup; the researcher's Zygisk module hooked `dl_iterate_phdr` briefly to hide the packed library from Promon's `.init_array` scan, then restored original bytes immediately. Pure hook persistence is detectable.
- **Native-to-Java reporting channel:** Java reads from a file descriptor stored in a static int; replacement shields must keep a pipe/socket open so the Java reporting thread doesn't crash on `adoptFd(-1)`/EOF.
- **Current hardening:** 9.0.1/9.2.0 add defensive changes against this class of static repackaging/bypass; public tooling/repo not provided in the article; target-specific values required.

### 2.4 iOS analysis (Clash Royale `scrollx` / SHIELD ~8.1.2) — architecture lessons
Source: Braeden Weaver, "Promon Shield Mobile" (2026-10-05, 63-min reverse-engineering post). **iOS-specific constants/classes do not transfer directly to Android**, but the design principles and telemetry behavior matter.

Detections:
- **Anti-debug:** `getppid() != 1`; background thread every 5 s checks `P_TRACED` via `sysctl(KERN_PROC)`, `getppid()`, and TTY on `stderr` via `ioctl(FIODTYPE)`; gated by a never-written `trapFlag` guess; raw `SVC 0x80` syscalls through a single stub; imports resolved via three encoded pointer tables + custom Mach-O export-trie resolver; strings built at runtime (>1,100).
- **Self-integrity:** five additive checksum guards + five XXH64 hashes over `__text` (ranges/seed/expected constants encoded in descriptors); additive sums share same range and can be balanced by moving delta, XXH64 is nonlinear and hash function lives inside hashed range; checks run from several callbacks/workers, including an Objective-C notification callback for screen capture. On mismatch, spawns hidden suicide thread (or exits if pthread_create fails).
- **Bundle/executable integrity:** encrypted manifest (`ii.txt`, Salsa20) lists main executable, `scrollx` framework (both required, signed), plus 53 optional frameworks/dylibs (if present, must be signed). Re-implements Apple code-signature verification: `LC_CODE_SIGNATURE`, CodeDirectory magic/flags (reject ad-hoc), team-id policy, page hashes, CMS/PKCS#7 signature & X.509 chain.
- **Hook integrity:** 38 watched functions (anti-debug/env primitives `ptrace`, `sysctl`, `fork`, `stat`, `lstat`, `fstat`, `access`, `open`, `fopen`, `popen`, `system`, `realpath`, `readlink`, `task_threads`, `vm_region_64`; dyld APIs `dlopen`, `dlsym`, `dladdr`, `_dyld_image_count`, etc.; BoringSSL `SSL_CTX_set_custom_verify`, `SSL_set_custom_verify`; Security.framework `SecTrustEvaluate*`, `SecKeyVerifySignature`, etc.). Checks: `dlsym(RTLD_DEFAULT)` points into expected image; first instruction word unchanged; import pointer slot inside expected image.
- **ObjC method ownership:** watches CFNetwork TLS challenge methods plus Shield's own `NSData` category; verifies IMP's `dladdr` image path; protects Shield's own callback objects' implementations/first words (so patching the reaction layer is also detected).
- **System library hashes:** `libsystem_kernel.dylib`, `libsystem_c.dylib`, `libdyld.dylib` `__TEXT,__text` SHA1/SHA256 against manifest entries (raw `open`/`pread`).
- **Loaded-image scanner:** 14 image-name patterns (`MobileSubstrate`, `CydiaSubstrate`, `SubstrateLoader`, `SubstrateBootstrap`, `libsubstitute`, `TweakInject`, `xCon`, `Liberty.dylib`, `FridaAgent`, `SSLKillSwitch`, `libellekit`, `systemhook`, `libroothide`, `roothideinit`) and 12 symbol names (`MSHookFunction`, etc., plus three leftover bypass symbols `replaced_IsAppCheckerPolicyViolated`, `replaced_devReadPermissionModified`, `replaced_checkRootPermissionAtPath`); scans dlsym, image list, second image enumerator.
- **Thread entrypoint check:** every thread's start routine must resolve via `dladdr` to a loaded image (catches manually mapped/shellcode threads).
- **Mach-O `__ostekake` handshake:** tiny segment/interface used by detection core and callback layer to find each other without imports; 5 callbacks: emulator, hooking frameworks, library injection, custom messages, `reportAndScheduleTermination`; 7-slot table; event queue until handler registers. Events: type 0 libraryInjectionPrevented, 1 emulatorDetectedCallback, 2 hookingFrameworksDetectedCallback, 3 dispatchCustomTypedMessage, other → killpg(SIGKILL)+exit(1).

Response/telemetry:
- **Reason codes mapped:** 0 jailbreak; 2 repackaging; 3 screenshot (`UIApplicationUserDidTakeScreenshotNotification`); 5 hooking frameworks; 6 screen recording (`[[note object] isCaptured]` / `screenRecordStatusChanged:`); 8 Frida or emulator; 1,4,7,9,16 unallocated in public analysis (debugger/SIP/developerMode/etc. candidates).
- **Policy** from `config-encrypt.txt` (RSA signature, AES-CBC with runtime-generated AES tables from a 314 KB function, zlib; per-reason URL templates, signing key at policy+80, hard-exit flag at policy+1216).
- **Report URL:** if template non-empty, builds URL with placeholders `%REASON%`, `%MANUFACTURER%`, `%MODEL%`, `%VERSION%`, `%OSVER%`, `%JAILBREAK%` (reason 0), optionally `%PKGID%` etc. for reason 256; appends `shrand`, `shts`, and `shhash` (32-byte keyed hash hex) for integrity. Opens URL in browser; if detection fires pre-UI, creates throwaway `UIApplication` ("PromonApplication") just to open URL.
- **Termination:** after 0.5 s on main queue: if policy hard-exit flag set → raw `exit(1)`; else deliberate crash with `SP=LR=FP=X28=0x123456789A00`, registers loaded with deterministic seeded values (reason encoded in X1), stack wiped — crash report PC is recognizable. On iOS, keychain flag (`PromonService` / account derived from `PromonKeyV2`, 5-byte encoded bit) persists across app deletion/reinstall to remember flagged devices.
- **Takeaway for our project:** SHIELD is defense-in-depth, anti-patching, self-hashing, and telemetry-oriented; screenshot/screen-recording detections exist in Supercell's iOS game (Clash Royale) and may have Android equivalents. Exact Hay Day Android behavior must be observed, not inferred from iOS constants. Also note the 2026 Android bypass required hooking `dl_iterate_phdr` to hide the shield library and restoring the hook quickly — persistent Zygisk/Shamiko-style hooks are risky against modern SHIELD.

## 3. Remote screen / remote control vs SHIELD — what can be seen

| Remote-control mechanism | What SHIELD / Android can observe | Notes / evasion cost |
|---|---|---|
| ADB over TCP + scrcpy/ws-scrcpy | `ro.debuggable`, `ro.secure`, `service.adb.root`, `service.adb.tcp.port`, `init.svc.adbd`, open listener on 5555 (or any port), adbd process, shell UID, developer settings; 7.0 changelog explicitly adds **ADB status detection**; SHIELD can scan `/proc/net/tcp` if permitted | `resetprop` fake props do not remove the socket/process. Moving port only defeats naive port-5555 checks. Replacing adb with a baked-in system service is the only way to keep live screen control without adb; still leaves emulator tells. |
| Screen capture / recording | `FLAG_SECURE` makes scrcpy/screen capture black on Android 12+ (non-root); Android 14 adds screenshot-detection callback; Android 15 adds screen-recording callback (MediaProjection) that foreground apps can register; iOS SHIELD reasons 3 & 6 show Supercell configures screenshot/recording detection at least on iOS | Software capture via MediaProjection is detectable on Android 15. `adb screencap`/scrcpy rely on ADB. Root + DisableFlagSecure/LSPosed is proven to bypass FLAG_SECURE but adds root/LSPosed hook artifacts that SHIELD checks. Hardware video-out (if not FLAG_SECURE-blocked) leaves no MediaProjection callback. |
| Accessibility-based remote control / automation | Installed accessibility services enumerated + whitelist by name/signature (2018 paper); `Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES` readable; input injection via accessibility is app-visible | Avoid installing AccessibilityService apps (Auto.js, Tasker, TeamViewer, macro tools). Baked system service or hardware HID avoids this. |
| Frida / Zygisk / LSPosed / Shamiko / Magisk | Root artifacts & props, file watches on `/system/bin` etc., mapped hook libs, ART Xposed symbols, `/proc/self/maps` scan, `dl_iterate_phdr` hook checks (>=8.2.4), APK/lib checksums, in-memory code | Current SHIELD is built to detect hooks and root hiding; Shamiko's root hiding is not a clean win against a native self-integrity RASP. 2026 bypass used a Zygisk module but had to immediately unhook `dl_iterate_phdr`; technique was patched in 9.0.1. |
| VPN / HTTP proxy inside Android | Android 15 `ConnectivityManager`/`NetworkCapabilities` shows `TRANSPORT_VPN`; `tun0`/`VpnService` interface; system proxy properties (`http.proxyHost`, `global_http_proxy_host`, `Settings.Global.HTTP_PROXY`) are readable; redroid boot proxy args leave system proxy settings; proxy/VPN apps appear in package list | Use sidecar netns outside Android (Android sees plain eth0) rather than in-Android VPN/proxy apps or system proxy settings. Note a shared-netns tun2socks sidecar still exposes tun0 to Android if it lives in the same netns. |
| Emulator / ARM translation / software GPU | `/proc/cpuinfo`, props, `ro.dalvik.vm.native.bridge`, native-bridge libs in `/proc/self/maps`, `uname`/`/proc/version` x86_64, auxv/HWCAP, arm64 libs running on x86_64, SwiftShader GL/Vulkan strings, no sensors/SIM/telephony, `qemu=1`/redroid boot args | Cannot be fully fixed by prop spoofing; requires hiding native bridge/ABI/kernel/GPU tells or not using Redroid. |
| Sensors / telephony / device binding | Build.SERIAL, IMEI (if permission), Android ID, sensors list, carrier/SIM state, camera/mic, battery, network type; device binding values stored by app/backend | Stock physical phone has real values; Redroid returns empty/emulated values unless emulated via frameworks; backend may notice changing device identity. |

### 3.1 "Alter the phone itself" — options and verdict
- **If "phone" = a real physical phone:**
  - **Recommended for stealth:** keep bootloader locked, stock ROM, no root, no Magisk; after provisioning, turn off Developer Options/USB debugging, disable/remove third-party accessibility services, overlays, VPN/proxy configs and remote-control apps. Install updates via USB temporarily (ADB off during gameplay). Use **hardware-level remote screen/control**:
    - Video out via USB-C DP alt mode/HDMI + capture card (UVC) to host; check whether Hay Day/SHIELD/FLAG_SECURE blackens external output.
    - Input via USB OTG HID or Bluetooth HID bridge (Raspberry Pi/ESP32-style hardware) — Android sees normal HID touch/keyboard/mouse events, not `adb shell input`, not accessibility, not shell UID. No app-side remote-control artifact.
    - Caveats: Galaxy A16 is a budget phone; verify USB-C DP alt mode (many A-series do not output video); one phone per instance (no container scaling); still violates "automation" ToS if macros/bots are involved; hardware capture might be blocked by `FLAG_SECURE` (test). A phone with a real video-out path and non-flag-secure target is the cleanest way to defeat remote-screen/control checks.
  - **Software remote on stock phone:** scrcpy/VNC/TeamViewer/accessibility apps = ADB listener/settings + potentially MediaProjection/screen-recording callbacks + accessibility list + FLAG_SECURE blackout. Detectable; not recommended.
  - **Rooted/custom-ROM phone (Shamiko/Zygisk/LSPosed, patched framework, etc.):** adds root/bootloader/AVB/hook/map/filesystem evidence; SHIELD checks specifically target these; 2026 bypass already patched; high maintenance and low odds.
- **If "phone" = the emulated Redroid instance:**
  - You control the OS image, so **build-time changes** (baked init service for screen capture/input, patch SurfaceFlinger/WindowManager to not honor FLAG_SECURE, remove adb listener after provisioning) avoid runtime hooks/root files, but:
    - App-level detection of emulator/native bridge/x86_64/SwiftShader remains the core problem.
    - A baked remote agent still has a process/memory mapping/files; SHIELD's maps scan and process/model checks may see it (less visible if integrated into system_server/SurfaceFlinger, but unproven).
    - Patching framework/OS may break app semantics; no evidence yet of Android SHIELD hashing system libs like iOS does, but 9.x behavior for Hay Day is unverified — treat as hypothesis to test, not a plan.
  - Using ws-scrcpy normally keeps adb listening; hiding adb only cosmetically (resetprop) does not remove `/proc/net/tcp` sockets or adbd. If you must stay on Redroid, the most realistic paths are: (a) baseline-test if SHIELD config even cares about emulator/adb, (b) bake a system-level remote service replacing scrcpy/adb, (c) accept detection risk.
- **Verdict:** "alter the phone itself" works best as **don't install the remote-control software inside Android at all** (stock phone + hardware capture/HID); on Redroid, OS-level patching is a research project, not the first move. Run the unmodified baseline first.

## 4. Host / Redroid constraints found in this workspace

- Host: Linux `7.3.6-1-cachyos` x86_64, KVM guest, 8 visible vCPUs of AMD EPYC 9645 (AuthenticAMD, `hypervisor` flag), ~15 GiB RAM (~8.7 GiB available at inspection), swap ~23 GiB, no GPU. Headless; Redroid must use `androidboot.redroid_gpu_mode=guest` (SwiftShader).
- Binder: `/proc/filesystems` shows `nodev binder` and `/sys/module/rust_binder` exists; **no `binder_linux` module** (`modinfo binder_linux` fails), no `/dev/binder*`/`/dev/binderfs` currently. Phase-1 `modprobe binder_linux ...` from the pasted plan will not run as written; mount/setup binderfs (or use appropriate binder device nodes) and verify.
- Docker 29.10.2 installed, but the daemon socket was unreachable at inspection (`Cannot connect to /var/run/docker.sock`); start/check daemon and user permissions. `sudo -n true` works passwordlessly. `iptables`/nftables/Docker rules need checking; **iptables `DOCKER-USER` only sees forwarded traffic, not container→host-local (INPUT) traffic** — it does not protect host services, SSH, WireGuard endpoint, or public IP; host has an `ens3` public IP and a WireGuard `tun0` (10.8.0.6). Add explicit INPUT/nft rules and cloud metadata/link-local blocks (169.254.169.254) if isolation is claimed. ws-scrcpy bound to `127.0.0.1:8000` is only reachable locally (use SSH forward; binding to WireGuard IP would need firewall policy).
- ERSTT image tags (Docker Hub API, all pushed 2025-04-22, unpinned):
  - `15.0.0_ndk_AVD` sha256:6c259722… (856.9 MB compressed)
  - `15.0.0_ndk_magisk_AVD` sha256:c21d6f7b… (already has Magisk)
  - `15.0.0_ndk_litegapps_AVD` sha256:ba40e6eb…
  - `15.0.0_ndk_magisk_litegapps_AVD` sha256:090bc52a…
  - `13.0.0_ndk_ChromeOS`, `13.0.0_ndk_magisk_ChromeOS`, `13.0.0_ndk_magisk_litegapps_ChromeOS`, `13.0.0_houdini_ChromeOS`, etc.
  - README: `15.0.0_ndk_AVD` derived from `AVD_35_ext15_r01`, NDK translation 0.2.3, "Translation supports arm64-v8a only"; `_magisk`/`_litegapps` optional.
- **Boot risk:** public compatibility report (instadroid docs) says `erstt/redroid:15.0.0_ndk_AVD` doesn't boot on their recent host kernel: `hwservicemanager` and `servicemanager` crash fatally within ~3 s ("binder ABI mismatch"); second attempt with higher memory/shm same result. Test the image alone on this host first before building a custom Dockerfile; if it dies, investigate binder compatibility/source or other images. (ERSTT tags are from Apr 2025; current Promon/Hay Day target is Dec 2026.)
- Other Redroid pitfalls (from Yklein888/android-cloud-phones, 2026): Redroid's `netd` overwrites routing tables/installs rules; sidecar `tun2socks` routing must use own tables/rules and periodically reassert; proxy route must live outside main table + `--interface eth0` to avoid tunnel loop; if sidecar is recreated, phone container must be recreated (netns cannot be re-pointed); verify netns inode equality; `ro.build.fingerprint` must fit Android's 92-byte `PROP_VALUE_MAX` (their 103-char fingerprint broke Chrome); Android `ip rule` priorities matter.
- Min Android issue: support page says Android 15+; ERSTT 15 image is needed unless runtime testing shows Android 13 works. `15.0.0_ndk_AVD` is Android 15; `13.0.0_ndk_ChromeOS` is a fallback only if OS-version enforcement is absent (manifest minSdk 32 alone permits it). Public report says 13.0.0_ndk_ChromeOS works; but Hay Day 1.74.99 may enforce 15 (server or app check).
- Magisk plan issues: ERSTT already has prebuilt `_magisk_AVD`; `15.0.0_ndk_magisk_AVD` maybe same boot failure base. Manual `/sbin` binaries + `/vendor/etc/init/magisk.rc` differs from known bootless Magisk injection (redroid-script injects hooks into `bootanim.rc` / init rc, copies binaries under `/system/etc/init/magisk` and `/sbin`); SELinux context/init parsing must be verified. Shamiko needs Magisk + Zygisk + module installation; "install via adb" only works with `adb install` for APK; Shamiko is a module zip installed via Magisk (UI or `magisk --install-module`), and Magisk Manager itself leaves package/artifacts SHIELD detects. Determine what needs root before investing.

## 5. HTTP proxy egress for Redroid

### 5.1 Requirements
- **Transparent to apps:** games/native code often ignore Android's system proxy; do not rely on per-app proxy config.
- **No Android-visible proxy/VPN state** if SHIELD checks `NetworkCapabilities.TRANSPORT_VPN`, `tun0`, `Settings.Global` proxy keys, `http.proxyHost`, etc. Prefer egress handled outside the Android network namespace.
- **Per-instance sticky exit IP**, auth support, no TLS MITM/CA installation (Promon/secure comm can pin certs; Android user CAs are not trusted for targetSdk 34+ by default anyway).
- **Handle DNS, UDP/QUIC, IPv6** so traffic doesn't leak around the proxy.
- Keep management (ADB/ws-scrcpy) on a separate plane from game egress; don't expose adb through the rotating proxy.

### 5.2 Native Android/Redroid proxy knobs (limited)
- Redroid boot params: `androidboot.redroid_net_proxy_type=static|pac|none|unassigned`, `androidboot.redroid_net_proxy_host`, `androidboot.redroid_net_proxy_port` (default 3128), `androidboot.redroid_net_proxy_exclude_list`, `androidboot.redroid_net_proxy_pac`; DNS: `androidboot.redroid_net_ndns`, `androidboot.redroid_net_dns1..N`.
  - Redroid maintainer notes: **password-protected proxies not supported** by these args; **many apps do not use these proxy settings**; try VPN inside Redroid or a transparent proxy outside the container if you need all traffic.
- Android global settings: `adb shell settings put global http_proxy host:port` (and `global_http_proxy_host`, `global_http_proxy_port`, `global_http_proxy_exclusion_list`, `global_proxy_pac_url`); this sets Java `http.proxyHost`/`https.proxyHost` through `Proxy`/`ProxySelector`, bypassed by native/raw sockets and `Proxy.NO_PROXY`.
- Both are visible to the app if it reads props/settings; both may be ignored by Hay Day's networking. Use only for quick tests.

### 5.3 Recommended: per-instance transparent sidecar network namespace
This is the architecture proven in the wild for Redroid fleets (ref: `Yklein888/android-cloud-phones`, 2026; validate/adapt code, it is a small third-party repo, 0 stars, treat as reference not vetted tooling):

```
<name>-net sidecar (owns netns, runs proxy client + tun)
        |  --proxy http://user:pass@proxy:port
        v
   upstream HTTP proxy -> internet
<name> redroid container joins sidecar netns (network_mode: container:<name>-net)
```

- Use **tun2socks** (`xjasonlyu/tun2socks`) with `--proxy http://<user>:<pass>@host:port`: HTTP proxies must support **CONNECT**; Basic auth supported; `--interface eth0` avoids routing-loop; `--fwmark`/policy routing alternative.
- `tun2socks` protocol support (docs): HTTP CONNECT (no UDP), SOCKS5 (UDP support), Shadowsocks (UDP), Relay. **HTTP proxy cannot carry UDP**. If Hay Day/Play/QUIC uses UDP, either:
  - block UDP 443/QUIC so apps fall back to TCP (test if game falls back);
  - get a SOCKS5/Shadowsocks upstream with UDP ASSOCIATE, or a full TUN/VPN proxy provider;
  - use Mihomo/Clash.Meta or sing-box TUN sidecar with `http` outbound + fake-IP DNS (HTTP outbound proxies still only TCP; Mihomo/sing-box can reject unsupported UDP). Fake-IP mode recovers hostnames for CONNECT so upstream proxy resolves DNS remotely (better than a pure IP-level TUN→HTTP bridge).
- DNS:
  - With pure tun2socks + HTTP proxy: Android sends DNS UDP/53, which HTTP cannot carry. The fleet repo's choice: **bypass DNS IPs out of the tunnel** (DNS queries exit on host IP; all TCP still through proxy; DNS carries no account identity, but source-IP DNS leak and geo mismatch possible). Android resolver pointed at bypassed IPs.
  - Better for stealth: run a DNS forwarder/DoH/DoT path via the proxy (e.g., Mihomo fake-IP + DoH over proxy, or local DNS-to-TCP relay through the proxy) so resolver and exit region match; verify with DNS leak tests.
  - Block/reject other UDP (QUIC/443) to avoid leaks; disable IPv6 or tunnel it (leaks otherwise). Simple `dns: 9.9.9.9` on the bridge definitely leaks.
- Android `netd` routing fights TUN sidecars:
  - Redroid `netd` installs `table 1002` (default via eth0) and rules (e.g., `29000: from all fwmark 0/0xffff iif lo lookup 1002`) before main table. Need own routing tables + high-priority rules (e.g., direct proxy IP/table 1081, local subnet table, DNS, then `everything -> table 1080 -> tun0`); **netd flushes unknown routing tables** (not just rules), so re-assert routes/rules for ~2 min after boot, then periodically; tun2socks proxy route must not be in main table; bind tun2socks upstream to eth0 (`--interface eth0`); health check via tunnel counters and exit-IP probe; sidecar start before phone; sidecar/phone netns inode must match; if sidecar restarts, recreate phone; ports publish on sidecar, not phone.
  - Management/ADB on local bridge must bypass TUN (rule for 172.17.0.0/16 or custom subnet → eth0). Watch out when redirecting default route; keep adb reachable or you lock yourself out.
- **Stealth variant (no Android-visible tun0):** instead of sharing netns with a tun sidecar, keep redroid in its own netns with `eth0` on a Docker bridge whose packets are routed by the host into a proxy-handling netns (veth + policy route); inside that proxy netns run tun2socks/Mihomo TUN. Android sees only normal `eth0`; no `tun0`/VpnService tell. More setup but cleaner against VPN-interface checks. (With shared netns, Android sees the tun interface in its netns; whether SHIELD checks that is unknown.)
- **Do not** use an in-Android VPNService app (Clash/Shadowsocks/PCAPdroid/Postern) if avoiding VPN visibility; it registers a VPN, appears in packages, and may be detected. Do not install MITM CA/certs; CONNECT tunnel needs no interception.
- Operational:
  - **One sticky upstream per instance/account.** Rotating exit IP mid-session can trip server-side risk/consistency; create a new sidecar/container for a new IP. Match proxy country to device locale/timezone; avoid sharing one IP across many accounts.
  - Verify exit IP from a test process in the tuned netns or by probing sidecar's upstream directly + `tun0` rx/tx counters; from sidecar uid 0, Android netd may route probes wrong (fleet repo notes). Check DNS leak (e.g., request a DNS-recording/echo service) and UDP/QUIC leaks (packet capture on eth0).
  - Proxy reputation matters: datacenter HTTP proxies are easily flagged; residential/mobile IPs have better reputation but cost/ethics. Server-side signals beyond IP: TLS/JA3 fingerprint, login geolocation, device binding, account graph, IP–ASN, timing/behavior.
  - Reference snippets: `tun2socks --device tun0 --proxy http://user:pass@proxy:port --interface eth0 ...`; `redroid ... androidboot.redroid_net_proxy_type=static ...` for testing only. See `Yklein888/android-cloud-phones` `scripts/redroid-proxy-up.sh` for policy-routing rules and watchdog design (third-party reference; review before use).

### 5.4 Minimal implementation sketch (to validate, not yet tested here)
1. Start a per-instance sidecar container that owns a network namespace (`--cap-add=NET_ADMIN --device /dev/net/tun`, attached to the Docker network that will hold port 5555/ws-scrcpy). Run `tun2socks` inside it:
   ```yaml
   # tun2socks config.yaml
   device: tun://tun0
   proxy: http://USER:PASS@PROXY_HOST:PORT   # percent-encode credentials; must support CONNECT
   interface: eth0                            # bind upstream socket to real NIC, not tun0
   loglevel: info
   ```
   Then install dedicated policy-routing tables/rules: direct table for the proxy IP + local bridge + DNS path, default table for everything else into `tun0` via a high-priority rule; re-assert after redroid's `netd` boots (it flushes unknown tables); ensure `tun0` has an address and MTU sane; sysctls for forwarding if routing between Docker bridge and TUN are needed.
2. Start redroid with `--network container:<name>-net` (joins sidecar netns) or with host-routed veth into a separate proxy netns (stealth variant). Publish ADB/ws-scrcpy only on the sidecar/firewalled management interface; do not route management through the upstream proxy.
3. Verify from a test client in the same netns path (not uid 0 inside sidecar): TCP destination IP seen by upstream proxy, DNS resolution path, UDP/QUIC blocked or proxied, and `tun0` rx/tx counters both increase. Probe an exit-IP echo endpoint through the same path; compare to host IP. Verify `/proc/<pid>/ns/net` inode of redroid and sidecar match; if sidecar restarts, recreate redroid.
4. Only after TCP/DNS/leak tests pass, launch Hay Day on a throwaway account and capture `tcpdump` on the sidecar's external interface to see whether the game uses UDP/QUIC or non-443 TCP ports; adapt (SOCKS5+UDP or Mihomo fake-IP) before scaling.
5. Rotate only by recreating the sidecar+network namespace (new sticky IP); keep old `/data`/account mappings explicit; never rotate mid-session or share an IP across accounts.

## 6. Suggested next experiments (in order)

1. **APK static triage (no device required):**
   - Download the APKM bundle (or arm64-only variant 3) from APKMirror; verify size/hash; unzip splits; locate base APK + `arm64_v8a` split + dpi split.
   - List native libs: look for randomized, unusually large `lib*.so` in `lib/arm64-v8a` (Promon shield), packer `.pb`/`.spd` sections, `DT_INIT`; run APKiD; inspect `assets/` for random `.dat`; grep strings for `promon`, `libshield`, `Promon`, config keys; identify Promon version if possible.
   - Check whether main game lib is arm64-only or both; inspect manifest for `FLAG_SECURE`-related flags? (manifest can't show runtime `FLAG_SECURE`; code inspection/smoke test needed). Record permissions/splits.
   - Do not patch/repackage the APK for production; integrity checks + ToS.
2. **Redroid baseline boot:**
   - Start Docker daemon; mount/setup binderfs (no `binder_linux` module); smoke-test **unmodified** `erstt/redroid:15.0.0_ndk_AVD` or `_magisk_AVD` first (boot to `sys.boot_completed`, `adb shell id`). If `hwservicemanager` dies (known binder ABI issue on recent hosts), try another image/build or investigate; do not layer Dockerfile build on unbootable base.
   - Check whether `15.0.0_ndk_AVD` needs `qemu=1`/`androidboot.hardware=redroid`; verify no GMS; check boot props/cpuinfo/abilist/GL renderer.
3. **Hay Day baseline (minimal changes):**
   - Install bundle splits via `adb install-multiple` (base + arm64_v8a + dpi split + needed language splits); launch; capture logcat, screen, network; **observe whether SHIELD blocks/emulator-detects at all** and what the failure looks like (exit/dialog/crash/report).
   - Compare with/without system proxy; test whether Hay Day uses UDP/QUIC (tcpdump in container/host), whether screen capture is black (FLAG_SECURE), whether accessibility service / ADB/enable triggers anything. Use throwaway Supercell ID.
   - Define observable pass/fail (cold boot → install → launch → Supercell ID sign-in → farm loads → 10 min interaction without Shield exit/crash/telemetry report); capture evidence.
4. **Decide architecture with evidence:**
   - If baseline passes: no spoof/Magisk/proxy needed beyond egress; keep stack minimal.
   - If SHIELD exits on emulator/adb: choose stock ARM phone + hardware capture/HID (stealth) vs Redroid spoof/hook (risk/effort); drop Magisk unless required; fix device profile to Exynos 1330 s5e8535 etc.; plan for Android 15.
5. **Proxy egress:**
   - Build one tun2socks sidecar + one redroid instance in a custom netns; upstream test HTTP CONNECT proxy with auth; validate TCP, DNS, QUIC/UDP blocking; add leak checks; then test Hay Day login through it with a fresh account; only then scale/rotate.
6. **Operational hygiene:** keep credentials/proxy lists in untracked files; never test on main account; record every SHIELD reason/URL/crash signature observed; note door: patching SHIELD is high-effort and current versions are hardened (see 9.0.1/9.2.0).

## 7. Chosen path (2026-12-28)

- User decided to test a **stock phone + MacBook Air M5 webcam + ESP32 Bluetooth HID device spoofer + CoreML homography + Apple Vision Framework OCR** rig instead of Redroid.
- Why this fits the findings: no ADB, no root/Magisk/Zygisk, no accessibility service, no MediaProjection, no VPN/proxy inside Android. The webcam views the physical screen externally (`FLAG_SECURE` only affects digital capture), and ESP32 HID input appears to Android as ordinary Bluetooth keyboard/mouse/digitizer input. Phone stays stock and locked (after provisioning; disable Developer Options/USB debugging and avoid installing remote-control apps).
- Open engineering checks before relying on it:
  - ESP32 HID capability: Classic Bluetooth vs BLE HID, Android support for absolute-touch/digitizer reports vs keyboard/mouse; pairing/reconnect flow and latency; avoid an obviously emulator-style device name/VID/PID.
  - Optical stack: camera mount, exposure, focus, reflections/moiré; homography stability; Vision OCR accuracy and latency on moving Hay Day UI; mappings from screen pixels to HID coordinates; auto-lock, notifications, brightness/color settings.
  - Interaction mode: is this human-in-the-loop remote play, or a closed OCR/controller loop? Closed-loop automation still risks server-side behavioral bot detection and violates Supercell's automation ToS; use disposable accounts either way.
- **Redroid cleanup (2026-12-28):** checked workspace (`/home/whipsthellamasass/downloads/redroid`) and Docker storage. No `erstt`/`redroid` image references, container metadata, volumes, or redroid system files exist; Docker daemon is disabled/failed (no socket). No redroid image was downloaded by this session, so nothing to purge. Pre-existing `/var/lib/docker` data (~162 MB, dated Dec 25) was left untouched.

## 8. Sources

User-provided / primary:
- Braeden Weaver, "Promon Shield Mobile" (2026-10-05, 63-min read; iOS Clash Royale `scrollx`): https://braedenweaver.com/blog/promon-shield/
- Uptodown Hay Day older versions: https://hay-day.en.uptodown.com/android/versions — returned 404 to the static reader; fetched with curl + desktop UA (200 OK); latest 1.74.99 XAPK Dec 26 2026 Android +12L, then 1.73.91, 1.73.89, 1.73.81, 1.72.86, etc.
- KiFilterFiberContext/promon-reversal (Brawl Stars Android teardown; checks/props/artifacts/anti-debug/hook/APK integrity): https://github.com/KiFilterFiberContext/promon-reversal
- Haupert, Maier, Schneider, Kirsch, Müller, "Honey, I Shrunk Your App Security: The State of Android App Hardening" (DIMVA 2018): ResearchGate URL was blocked by bot protection (HTTP 403); read the authors' PDF at https://obfuscator.re/nomorp-paper-dimva2018.pdf

Additional high-value sources found during this pass:
- 0xd4000001, "Promon: Unprotecting Your Favorite Mobile Game" (2026-10-05, current Android 7.4.1–9.0.0 analysis; patched): https://0xd4000001.com/posts/promon
- Promon, "How responsible disclosure helped us strengthen Shield for Mobile on Android" (2026-10-05; 9.0.1 LTS / 9.2.0): https://promon.io/security-news/how-responsible-disclosure-helped-us-strengthen-shield-for-mobile-on-android
- Promon SHIELD 7.0 changelog (2024; ADB/emulator/root detection upgrades): https://promon.io/security-news/new-promon-shield-7.0-september-2024
- Leeksov/ios-promon-research mirror (Supercell module list; Hay Day 1.74.99 `soilx` 1.8.1.4): https://githubhelp.com/Leeksov/ios-promon-research
- APKMirror Hay Day 1.74.99: https://www.apkmirror.com/apk/supercell/hay-day/hay-day-1-74-99-release/hay-day-1-74-99-android-apk-download/
- Supercell support/Hay Day: My Game Crashes! (Android 15+): https://support.supercell.com/hay-day/en/articles/my-game-crashes-3-2.html ; ToS: https://supercell.com/en/terms-of-service ; Safe & Fair Play: https://supercell.com/en/safe-and-fair-play ; Don't Be a Cheat: https://support.supercell.com/hay-day/en/articles/fair-play-dont-be-a-cheat.html
- Device Info HW SM-A166U: http://deviceinfohw.ru/devices/item.php?item=120534 ; DeviceInfo.app Galaxy A16 5G (Exynos 1330 s5e8535, ABIs): https://www.deviceinfo.app/devices/samsung/galaxy-a16-5g ; firmware history: http://firmwareindex.com/samsung/sm-a166u
- Docker Hub tags erstt/redroid API: https://hub.docker.com/v2/repositories/erstt/redroid/tags ; ERSTT repo: https://github.com/ERSTT/redroid ; instadroid compatibility note (15.0.0_ndk_AVD boot failure): https://raw.githubusercontent.com/ivylikethevine/instadroid/main/docs/COMPATIBILITY.md
- redroid-doc proxy issue #472 (system proxy args, limitations): https://github.com/remote-android/redroid-doc/issues/472 ; #114 socks5 multiple containers: https://github.com/remote-android/redroid-doc/issues/114
- tun2socks docs (proxy protocols incl. HTTP CONNECT auth, UDP support table): https://xjasonlyu.github.io/tun2socks/docs/usage/proxy-protocols ; options: https://xjasonlyu.github.io/tun2socks/docs/usage/command-line-options
- Yklein888/android-cloud-phones (redroid proxy fleet architecture/netd pitfalls, Oct 2026; third-party, low-star, review before use): https://github.com/Yklein888/android-cloud-phones
- kpa32, "Docker下Redroid对代理的支持" (gost + iptables REDIRECT; legacy iptables caveat): https://kpa32.github.io/post/%E7%BD%91%E7%BB%9C/Docker%E4%B8%8BRedroid%E5%AF%B9%E4%BB%A3%E7%90%86%E7%9A%84%E6%94%AF%E6%8C%81.html
- Android docs: `Settings.Global.HTTP_PROXY` / `GLOBAL_HTTP_PROXY_*`; `FLAG_SECURE`; Android 14/15 screenshot & screen recording callbacks; Guardsquare "How Does Android 15 Protect Against Screen Spying?" https://www.guardsquare.com/blog/android-15-screen-spying-protection
- scrcpy issue #3049 (Android 12+ FLAG_SECURE mirroring; DisableFlagSecure/root workaround): https://github.com/Genymobile/scrcpy/issues/3049
- Clash/Mihomo HTTP outbound + fake-ip/DNS docs: https://clash.md/guide/config/proxies ; https://wiki.metacubex.one/en/config/dns
