#!/bin/bash
set -e

cd /home/container

INTERNAL_IP=$(ip route get 1 2>/dev/null | awk '{print $(NF-2);exit}' || true)
export INTERNAL_IP

# Support embedded binary fallback when container volume has no ./thredox yet
if [ ! -f /home/container/thredox ] && [ -x /usr/local/bin/thredox ]; then
    cp /usr/local/bin/thredox /home/container/thredox
    chmod +x /home/container/thredox
fi

MODIFIED_STARTUP=$(echo -e "${STARTUP:-./thredox --config proxy.toml --plain-console}" | sed -e 's/{{/${/g' -e 's/}}/}/g')
echo ":/home/container$ ${MODIFIED_STARTUP}"

eval "exec ${MODIFIED_STARTUP}"
