FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends samba samba-vfs-modules smbclient attr tcpdump avahi-daemon dbus wsdd iproute2 samba-testsuite
COPY smb.conf.in /etc/samba/smb.conf.in
COPY entry.sh ask.py /
CMD ["/bin/sh", "/entry.sh"]
