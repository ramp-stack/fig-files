#!/usr/bin/env python3
"""Package the compiled, isolated simulator binary without changing the app."""
from pathlib import Path
import plistlib
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[2]
APP = ROOT / 'target/store-capture/FigFiles.app'
STAGING = ROOT / 'target/piston/ios/fig-files/staging/fig-files.app'
BINARY = ROOT / 'target/store-capture-build/aarch64-apple-ios-sim/debug/fig-files-store-capture'
assert BINARY.is_file(), 'Build the screenshot binary before packaging.'
assert STAGING.is_dir(), 'Piston iOS staging resources are required.'
APP.mkdir(parents=True, exist_ok=True)
for path in STAGING.iterdir():
    if path.name not in ('fig-files', 'Info.plist', '_CodeSignature'):
        if path.is_dir():
            shutil.copytree(path, APP / path.name, dirs_exist_ok=True)
        else:
            shutil.copy2(path, APP / path.name)
info = plistlib.loads((ROOT / 'ios/Info.plist').read_bytes())
info.update(CFBundleExecutable='fig-files-store-capture', CFBundleIdentifier='org.ramp.figfiles.store-capture',
            CFBundleName='Fig Files', CFBundlePackageType='APPL', CFBundleShortVersionString='0.1.0',
            CFBundleVersion='7', CFBundleInfoDictionaryVersion='6.0', CFBundleDevelopmentRegion='en',
            CFBundleSupportedPlatforms=['iPhoneSimulator'], DTPlatformName='iphonesimulator',
            UIDeviceFamily=[1, 2], MinimumOSVersion='17.0', LSRequiresIPhoneOS=True)
# A capture app must not claim the production invitation scheme.
info.pop('CFBundleURLTypes', None)
(APP / 'Info.plist').write_bytes(plistlib.dumps(info))
shutil.copy2(BINARY, APP / 'fig-files-store-capture')
subprocess.run(['codesign', '--force', '--sign', '-', str(APP)], check=True)
print(APP)
