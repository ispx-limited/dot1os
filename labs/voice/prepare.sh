#!/bin/sh
# Builds the Asterisk PJSIP registrar image and writes the test MQTT password in target/.
set -eu
images="${1:-dot1os}"
mkdir -p target/labs/voice/cpe
printf 'LabVoiceSecretPw99\n' > target/labs/voice/cpe/password
docker build -q -t "$images-voice-registrar" labs/voice/registrar >/dev/null
