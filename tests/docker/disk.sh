# disk OUTPUT MANIFEST SIZE [OPTION] (for run.sh and crash.sh): a data disk
# with just these files. (xtask takes them from work/disk.txt.)
disk() {
  while ! mkdir work/disk.lock 2>/dev/null; do sleep 0.2; done
  [ -e work/disk.txt ] && mv work/disk.txt work/disk.txt.aside
  printf '%b' "$2" > work/disk.txt
  cargo xtask disk --size "$3" -o "$PWD/$1" $4 > /dev/null 2>&1
  rm work/disk.txt
  [ -e work/disk.txt.aside ] && mv work/disk.txt.aside work/disk.txt
  rmdir work/disk.lock
}
