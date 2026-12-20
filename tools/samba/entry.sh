#!/bin/sh
sed -e "s/@MIN@/$MIN/" -e "s/@MAX@/$MAX/" -e "s/@SIGN@/$SIGN/" -e "s/@ENC@/$ENC/" /etc/samba/smb.conf.in > /etc/samba/smb.conf
mkdir -p /srv/data /srv/spool /run/samba
useradd -M rs2
chown rs2 /srv/data /srv/spool
printf 'secret\nsecret\n' | smbpasswd -s -a rs2
# Found by mDNS (Samba registers itself with Avahi) and WS-Discovery.
mkdir -p /run/dbus
cat > /etc/avahi/services/smb.service <<X
<?xml version="1.0"?><service-group><name>Test NAS $(hostname)</name><service><type>_smb._tcp</type><port>445</port></service></service-group>
X
dbus-daemon --system
# Avahi uses no interface without the MULTICAST flag, which this one lacks.
echo 0x1003 > /sys/class/net/eth0/flags || ip link set eth0 multicast on
avahi-daemon --no-drop-root --daemonize
wsdd --hostname SMBHOST --workgroup SAMBA > /var/log/wsdd.log 2>&1 &
exec smbd --foreground --no-process-group
