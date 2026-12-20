FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends samba samba-vfs-modules smbclient attr tcpdump
COPY smb.conf.in /etc/samba/smb.conf.in
COPY entry.sh /entry.sh
CMD ["/bin/sh", "/entry.sh"]
