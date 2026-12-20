#!/bin/sh
sed -e "s/@MIN@/$MIN/" -e "s/@MAX@/$MAX/" -e "s/@SIGN@/$SIGN/" -e "s/@ENC@/$ENC/" /etc/samba/smb.conf.in > /etc/samba/smb.conf
mkdir -p /srv/data /srv/spool /run/samba
useradd -M rs2
chown rs2 /srv/data /srv/spool
printf 'Secret1\nSecret1\n' | smbpasswd -s -a rs2
exec smbd --foreground --no-process-group
