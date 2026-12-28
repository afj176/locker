#!/bin/bash
# Take the App Store screenshots of Locker Remote for iOS: the same five screens
# on three simulators, one set for each place App Store Connect keeps pictures.
#
#     iphone63-*.png  a 6.3-inch iPhone  1206x2622  the iPhone pictures it requires
#     iphone69-*.png  a 6.9-inch iPhone  1320x2868  the optional large iPhone pictures
#     ipad13-*.png    a 13-inch iPad     2064x2752  the iPad pictures
#
# It refuses a 6.9-inch picture where it asks for the 6.3-inch ones, and the
# other way round. Needs a Mac with Xcode and an iOS simulator, and the core
# built by mobile/build-core.ps1 -Ios.
#
#     bash scripts/ci/screenshots.sh FOLDER
#
# The pictures show the demo machine the app carries, so the app connects to
# nothing and no machine that runs Locker is needed. The app is built for the
# simulator and started there once for each screen with `-demo SCREEN -as NAME`.
# That opens the sample machine at the screen, under that name and without its
# DEMO labels. Only a simulator build reads those arguments: see Automation in
# mobile/ios/LockerRemote/Model.swift.
#
# Each simulator is made for the run and deleted after it.
set -euo pipefail
fail() { echo "$1" >&2; exit 1; }
[[ $# == 1 ]] || fail 'Usage: screenshots.sh FOLDER'
[[ $(uname -s) == Darwin ]] || fail 'This needs a Mac with Xcode'
mkdir -p "$1"
out=$(cd "$1" && pwd -P)
bundle=wiki.locker.remote
name='Build box'
# In the order the store page shows them.
screens='machine service logs machines verify'

work=$(mktemp -d)
made=''
tidy() {
    for device in $made; do
        xcrun simctl shutdown "$device" > /dev/null 2>&1 || true
        xcrun simctl delete "$device" > /dev/null 2>&1 || true
    done
    rm -rf "$work"
}
trap tidy EXIT

cd "$(dirname "$0")/../../mobile/ios"

# The simulator's pictures carry an alpha channel, though nothing in them is
# transparent, and the App Store takes no picture that has one. This writes a
# PNG again without it.
cat > "$work/flatten.swift" <<'SWIFT'
import CoreGraphics
import Foundation
import ImageIO

for path in CommandLine.arguments.dropFirst() {
    let file = URL(fileURLWithPath: path) as CFURL
    guard let source = CGImageSourceCreateWithURL(file, nil),
        let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
        let canvas = CGContext(
            data: nil, width: image.width, height: image.height, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
    else { fatalError("Cannot read \(path)") }
    canvas.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    guard let flat = canvas.makeImage(),
        let target = CGImageDestinationCreateWithURL(file, "public.png" as CFString, 1, nil)
    else { fatalError("Cannot write \(path)") }
    CGImageDestinationAddImage(target, flat, nil)
    guard CGImageDestinationFinalize(target) else { fatalError("Cannot write \(path)") }
}
SWIFT
xcrun --sdk macosx swiftc -O "$work/flatten.swift" -o "$work/flatten"
# Try it on one of the app's own pictures, which is transparent, before the slow part.
cp LockerRemote/Assets.xcassets/pip-wave.imageset/pip-wave.png "$work/probe.png"
"$work/flatten" "$work/probe.png"
[[ $(sips -g hasAlpha "$work/probe.png") == *'hasAlpha: no'* ]] || fail 'Could not take the alpha channel out of a PNG'

command -v xcodegen > /dev/null || brew install xcodegen
xcodegen generate
xcodebuild -project LockerRemote.xcodeproj -scheme LockerRemote -configuration Debug \
    -destination 'generic/platform=iOS Simulator' -derivedDataPath "$work/build" CODE_SIGNING_ALLOWED=NO build
app="$work/build/Build/Products/Debug-iphonesimulator/Locker Remote.app"
[[ -d "$app" ]] || fail 'The build left no app for the simulator'

# Make a simulator of the newest device of a kind that an installed iOS runs, and
# print its identifier. simctl lists each kind as "Name (identifier)", in an order
# that differs between Xcode versions, so the names are sorted here: 17 before 16.
# The name has to end where the pattern does, or "Pro" would also find a Pro Max.
make() {
    local kind
    for kind in $(xcrun simctl list devicetypes | grep -E "^$1 \(" | sort -rV | sed -E 's/.*\(([^()]+)\)[[:space:]]*$/\1/'); do
        if xcrun simctl create 'Locker Remote screenshots' "$kind" 2> /dev/null; then return; fi
    done
    return 1
}

# What was wrong with a picture. The run goes on, so that one run shows every problem.
wrong=''
note() {
    echo "$1" >&2
    wrong="$wrong$1"$'\n'
}

# Start the app at each screen on one simulator and save a picture of each.
# $1 names the files, $2 is the simulator and $3 the sizes the App Store takes
# where that set goes.
shoot() {
    local kind=$1 device=$2 sizes=$3 bars='' n=0 screen file data waited size
    # A simulator's first start takes minutes, and reports on itself every second.
    xcrun simctl bootstatus "$device" -b > /dev/null
    # The status bar Apple shows: 9:41, full signal and a full battery.
    if [[ $kind == iphone* ]]; then bars='--cellularMode active --cellularBars 4'; fi
    # shellcheck disable=SC2086 # $bars is two options or none.
    xcrun simctl status_bar "$device" override --time 9:41 --dataNetwork wifi --wifiMode active --wifiBars 3 \
        $bars --batteryState discharging --batteryLevel 100
    xcrun simctl install "$device" "$app"
    for screen in $screens; do
        n=$((n + 1))
        file="$out/$kind-$n-$screen.png"
        xcrun simctl terminate "$device" "$bundle" > /dev/null 2>&1 || true
        xcrun simctl launch "$device" "$bundle" -demo "$screen" -as "$name" > /dev/null
        # The app leaves this file once the screen it was asked for is showing. The
        # first start on a new simulator can take two minutes.
        data=$(xcrun simctl get_app_container "$device" "$bundle" data)
        waited=0
        until [[ -e "$data/tmp/staged-$screen" ]] || ((waited >= 300)); do
            sleep 1
            waited=$((waited + 1))
        done
        if [[ ! -e "$data/tmp/staged-$screen" ]]; then
            # Keep a picture of where the app stopped, under a name nobody uploads.
            xcrun simctl io "$device" screenshot --type=png "$out/failed-$kind-$n-$screen.png" || true
            note "The app did not reach its $screen screen on the $kind simulator"
            continue
        fi
        # Give a screen that slides in time to settle.
        sleep 3
        xcrun simctl io "$device" screenshot --type=png "$file"
        "$work/flatten" "$file" || note "$kind-$n-$screen.png could not be written again without its alpha channel"
        size=$(sips -g pixelWidth -g pixelHeight "$file" | awk '/^ *pixel(Width|Height):/ { print $2 }' | paste -sd x -)
        [[ " $sizes " == *" $size "* ]] || note "$kind-$n-$screen.png is $size. The App Store takes $sizes there"
        [[ $(sips -g hasAlpha "$file") == *'hasAlpha: no'* ]] ||
            note "$kind-$n-$screen.png has an alpha channel, which the App Store refuses"
        echo "$kind-$n-$screen.png $size"
    done
    xcrun simctl shutdown "$device"
}

# The sizes are the ones App Store Connect took in each place in December 2026.
small=$(make 'iPhone [0-9]+ Pro' || make 'iPhone [0-9]+') || fail 'No installed iOS simulator runs a 6.3-inch iPhone'
made="$made $small"
shoot iphone63 "$small" '1206x2622 1179x2556'
large=$(make 'iPhone [0-9]+ Pro Max') || fail 'No installed iOS simulator runs a 6.9-inch iPhone'
made="$made $large"
shoot iphone69 "$large" '1320x2868 1290x2796'
tablet=$(make 'iPad Pro 13-inch' || make 'iPad Air 13-inch' || make 'iPad Pro \(12\.9-inch\)') ||
    fail 'No installed iOS simulator runs a 13-inch iPad'
made="$made $tablet"
shoot ipad13 "$tablet" '2064x2752 2048x2732'

[[ -z "$wrong" ]] || fail "Not every screenshot is fit for the App Store:"$'\n'"$wrong"
text="Took 15 App Store screenshots of Locker Remote's demo machine: five each on a 6.3-inch iPhone, a 6.9-inch iPhone and a 13-inch iPad."
echo "$text"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then printf '### App Store screenshots\n%s\n' "$text" >> "$GITHUB_STEP_SUMMARY"; fi
