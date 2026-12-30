#!/bin/sh
# Generates the test MQTT password file in target/ so no password file lives in git.
set -eu
mkdir -p target/labs/diag/cpe
printf 'LabDiagSecretPw77\n' > target/labs/diag/cpe/password
