#!/usr/bin/env python3
"""Capture the isolated simulator app. Requires the three simulators to be booted."""
from pathlib import Path
import argparse
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
OUTPUT = ROOT / 'app-store-screenshots' / 'Fig-Files-App-Store-Screenshots'
BUNDLE = 'org.ramp.figfiles.store-capture'
DEVICES = [
    ('20056654-4632-4EE8-B4F6-11DC3A83F2E3', 'iphone-1206x2622'),
    ('C1E39842-C2BD-4A3B-A5FC-7585BCBE10B1', 'iphone-large-1320x2868'),
    ('64E354CC-6891-4CA5-AD7D-88AB441B655E', 'ipad-2064x2752'),
]
SCREENS = [
    ('files', '01-files.png'),
    ('folder', '02-organize-folders.png'),
    ('preview', '03-svg-preview.png'),
    ('pdf', '04-pdf-preview.png'),
    ('shared', '05-shared-files.png'),
    ('sharing', '06-share-with-contacts.png'),
    ('contacts', '07-contacts.png'),
]

def simctl(*args):
    return subprocess.run(['xcrun', 'simctl', *args], check=True, capture_output=True, text=True)

parser = argparse.ArgumentParser()
parser.add_argument('--screens', nargs='+', choices=[screen for screen, _ in SCREENS])
args = parser.parse_args()
selected = [pair for pair in SCREENS if not args.screens or pair[0] in args.screens]

for device, folder in DEVICES:
    target = OUTPUT / folder
    target.mkdir(parents=True, exist_ok=True)
    simctl('install', device, str(ROOT / 'target/store-capture/FigFiles.app'))
    simctl('status_bar', device, 'override', '--time', '9:41', '--dataNetwork', 'wifi',
           '--wifiMode', 'active', '--wifiBars', '3', '--batteryState', 'charged', '--batteryLevel', '100')
    for state, filename in selected:
        simctl('launch', '--terminate-running-process', device, BUNDLE, state)
        time.sleep(8 if state in ('files', 'preview', 'pdf') else 5)
        simctl('io', device, 'screenshot', str(target / filename))
        print(folder, filename, flush=True)
