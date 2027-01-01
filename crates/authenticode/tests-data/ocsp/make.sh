#!/bin/sh
# An authority (ca), a good and a withdrawn certificate of it (one, two)
# that name an OCSP server and a list, its OCSP server's own certificate
# (ocsp), a certificate that is no such (one again), and answers: signed
# by the authority (by-ca), by the server (good, gone), by somebody (bad),
# out of date (old). Lists: for all that name the address (list), for
# another address (other), for authorities only (authorities).
set -e
cd "$(dirname "$0")"
t=$(mktemp -d)
cat > $t/c <<END
[ca]
default_ca = d
[d]
database = $t/index
serial = $t/serial
crlnumber = $t/crlnumber
new_certs_dir = $t
default_md = sha256
policy = p
unique_subject = no
[p]
commonName = supplied
[leaf]
basicConstraints = critical,CA:FALSE
extendedKeyUsage = serverAuth
authorityInfoAccess = OCSP;URI:http://ocsp.test
crlDistributionPoints = URI:http://crl.test/5.crl
[ocsp]
extendedKeyUsage = OCSPSigning
[list]
issuingDistributionPoint = critical,@i1
[i1]
fullname = URI:http://crl.test/5.crl
onlyuser = TRUE
[other]
issuingDistributionPoint = critical,@i2
[i2]
fullname = URI:http://crl.test/6.crl
[authorities]
issuingDistributionPoint = critical,@i3
[i3]
onlyCA = TRUE
END
: > $t/index; echo 1001 > $t/serial; echo 01 > $t/crlnumber
openssl req -x509 -newkey rsa:2048 -nodes -keyout $t/ca.key -out $t/ca.pem -days 9000 -subj "/CN=rs2 ocsp test" -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign
for n in one two ocsp; do
    x=leaf; [ $n = ocsp ] && x=ocsp
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout $t/$n.key -out $t/$n.csr -subj "/CN=$n"
    openssl ca -batch -config $t/c -in $t/$n.csr -out $t/$n.pem -cert $t/ca.pem -keyfile $t/ca.key -extensions $x -startdate 20260101000000Z -enddate 20500101000000Z -notext
    openssl x509 -in $t/$n.pem -outform der -out $n.cer
done
openssl x509 -in $t/ca.pem -outform der -out ca.cer
openssl ca -config $t/c -revoke $t/two.pem -cert $t/ca.pem -keyfile $t/ca.key
ask() { # file, certificate, who signs, more
    f=$1 c=$2 s=$3; shift 3
    openssl ocsp -index $t/index -CA $t/ca.pem -rsigner $t/$s.pem -rkey $t/$s.key -rmd sha256 -issuer $t/ca.pem -cert $t/$c.pem -reqout $t/q -no_nonce
    openssl ocsp -index $t/index -CA $t/ca.pem -rsigner $t/$s.pem -rkey $t/$s.key -rmd sha256 -reqin $t/q -respout $f.rsp "$@"
}
openssl ocsp -issuer $t/ca.pem -cert $t/one.pem -no_nonce -reqout one.req
ask good one ocsp -ndays 9000
ask gone two ocsp -ndays 9000
ask by-ca one ca -ndays 9000
ask bad one one -ndays 9000
ask old one ocsp -nmin 1
for n in list other authorities; do
    openssl ca -config $t/c -gencrl -crlexts $n -crldays 9000 -cert $t/ca.pem -keyfile $t/ca.key -out $t/l
    openssl crl -in $t/l -outform der -out $n.crl
done
rm -r $t
