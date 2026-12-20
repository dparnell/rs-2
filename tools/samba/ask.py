"""Send the datagram on standard input to a multicast group from an
ordinary port and print every answer of the next 1.5 s: address, hex."""
import socket, sys, time
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.sendto(sys.stdin.buffer.read(), (sys.argv[1], int(sys.argv[2])))
end = time.time() + 1.5
while (left := end - time.time()) > 0:
    s.settimeout(left)
    try:
        data, (addr, _) = s.recvfrom(9000)
    except TimeoutError:
        break
    print(addr, data.hex(), flush=True)
