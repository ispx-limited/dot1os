FROM alpine:3.21

RUN apk add --no-cache asterisk busybox-extras && mkdir -p /www /tmp/asterisk /var/run/asterisk && printf online >/www/index.html

COPY asterisk.conf /etc/asterisk/asterisk.conf
COPY modules.conf /etc/asterisk/modules.conf
COPY pjsip.conf /etc/asterisk/pjsip.conf
RUN chown -R root:root /etc/asterisk /tmp/asterisk /var/run/asterisk /var/lib/asterisk \
    && chmod 755 /etc/asterisk \
    && chmod 644 /etc/asterisk/*.conf

CMD ["sleep", "infinity"]
