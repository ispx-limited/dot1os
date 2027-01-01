#!/bin/sh
# Generates the test MQTT password file in target/ so no password file lives in git.
set -eu
mkdir -p target/labs/qos/cpe
printf 'LabQosSecretPw88\n' > target/labs/qos/cpe/password
