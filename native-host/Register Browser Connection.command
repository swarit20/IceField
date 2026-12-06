#!/bin/sh
set -eu
folder=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
"$folder/swiftfetch-native-host" --register
printf '%s\n' 'Open your browser extension settings and load the SwiftFetch extension.'
