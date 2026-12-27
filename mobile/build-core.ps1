#Requires -Version 7.4
# Build the Rust core for the native apps and write their bindings.
#   -Android  libraries for phones and the emulator, plus the Kotlin sources
#   -Ios      an XCFramework plus the Swift sources. Needs a Mac with Xcode.
# Both apps ignore these outputs in git: run this before Gradle or Xcode.
[CmdletBinding()]
param([switch] $Android, [switch] $Ios)
$ErrorActionPreference='Stop'
$PSNativeCommandUseErrorActionPreference=$true
if (!$Android -and !$Ios) {throw 'Pass -Android, -Ios or both'}
Push-Location $PSScriptRoot
try {
    # The bindings are read back from a library built for this computer.
    cargo build -p locker-remote-ffi --features bindgen
    $library='target/debug/' + ($IsWindows ? 'locker_remote.dll' : $IsMacOS ? 'liblocker_remote.dylib' : 'liblocker_remote.so')
    $bindgen=@('run','-q','-p','locker-remote-ffi','--features','bindgen','--bin','uniffi-bindgen','--','generate','--library',$library,'--no-format')
    if ($Android) {
        cargo @bindgen --language kotlin --out-dir android/app/src/main/java
        if (!$env:ANDROID_NDK_HOME) {
            $sdk=$env:ANDROID_HOME ? $env:ANDROID_HOME : $IsWindows ? "$env:LOCALAPPDATA/Android/Sdk" : "$HOME/Library/Android/sdk"
            $ndk=Get-ChildItem "$sdk/ndk" -Directory -ErrorAction SilentlyContinue | Sort-Object {[version]$_.Name} | Select-Object -Last 1
            if (!$ndk) {throw 'Install the Android NDK with the SDK manager, or set ANDROID_NDK_HOME'}
            $env:ANDROID_NDK_HOME=$ndk.FullName
        }
        # arm64 for phones and tablets, x86_64 for the emulator.
        cargo ndk -t arm64-v8a -t x86_64 --platform 28 -o android/app/src/main/jniLibs build -p locker-remote-ffi --release
    }
    if ($Ios) {
        if (!$IsMacOS) {throw 'Build the iOS core on a Mac'}
        cargo @bindgen --language swift --out-dir ios/Generated
        # Match the app's deployment target in ios/project.yml.
        $env:IPHONEOS_DEPLOYMENT_TARGET='16.0'
        foreach ($target in 'aarch64-apple-ios','aarch64-apple-ios-sim','x86_64-apple-ios') {
            # Only the static library: the app links it, nothing loads it at run time.
            cargo rustc -p locker-remote-ffi --release --lib --target $target --crate-type staticlib
        }
        New-Item -ItemType Directory -Force target/ios-simulator,target/ios-headers | Out-Null
        lipo -create target/aarch64-apple-ios-sim/release/liblocker_remote.a target/x86_64-apple-ios/release/liblocker_remote.a `
            -output target/ios-simulator/liblocker_remote.a
        # Xcode finds a C module by a file named module.modulemap beside its header.
        Copy-Item ios/Generated/LockerRemoteCoreFFI.h target/ios-headers/ -Force
        Copy-Item ios/Generated/LockerRemoteCoreFFI.modulemap target/ios-headers/module.modulemap -Force
        Remove-Item -Recurse -Force ios/LockerRemoteCore.xcframework -ErrorAction SilentlyContinue
        xcodebuild -create-xcframework `
            -library target/aarch64-apple-ios/release/liblocker_remote.a -headers target/ios-headers `
            -library target/ios-simulator/liblocker_remote.a -headers target/ios-headers `
            -output ios/LockerRemoteCore.xcframework
    }
} finally {
    Pop-Location
}
