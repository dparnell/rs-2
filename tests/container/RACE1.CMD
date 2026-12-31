container run -d --restart always --name w -v data:/d %1/alpine sh -c "dd if=/dev/zero of=/d/f bs=1M count=20 2>/dev/null; exit 1"
container rm -f w
container volume rm data
