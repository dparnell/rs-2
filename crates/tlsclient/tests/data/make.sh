#!/bin/sh
# The certificates of the tests: an authority (ca), servers of it by kind
# of key, one of an authority nobody knows (stranger), one that is over.
# Their keys are in no other use.
set -e
cd "$(dirname "$0")"
ext() { printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:test.example,DNS:*.wild.example,IP:127.0.0.1\n'; }
ca() {
    openssl req -x509 -newkey rsa:2048 -nodes -keyout $1.key -out $1.pem -days 9000 -subj "/CN=rs2 test $1" \
        -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign
}
leaf() { # name, authority, days from, to, key options
    n=$1 a=$2 f=$3 t=$4; shift 4
    openssl req -new -nodes -keyout $n.key -out $n.csr -subj "/CN=$n" "$@"
    ext > ext.tmp
    openssl x509 -req -in $n.csr -CA $a.pem -CAkey $a.key -set_serial 0x$(openssl rand -hex 8 | sed 's/^./4/') -not_before $f -not_after $t -extfile ext.tmp -out $n.pem -sha256
    rm $n.csr ext.tmp
}
ca ca
ca stranger-ca
leaf p256 ca 20260101000000Z 20500101000000Z -newkey ec -pkeyopt ec_paramgen_curve:prime256v1
leaf p384 ca 20260101000000Z 20500101000000Z -newkey ec -pkeyopt ec_paramgen_curve:secp384r1
leaf rsa ca 20260101000000Z 20500101000000Z -newkey rsa:2048
leaf old ca 20200101000000Z 20210101000000Z -newkey ec -pkeyopt ec_paramgen_curve:prime256v1
leaf stranger stranger-ca 20260101000000Z 20500101000000Z -newkey ec -pkeyopt ec_paramgen_curve:prime256v1
rm stranger-ca.key
