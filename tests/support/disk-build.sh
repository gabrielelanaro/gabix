# Test-only filesystems: install only the program explicitly requested by a test.
# Requires image-components.sh and repo_root from the caller.

arm_disk() (
    [ "$#" -eq 2 ] || { echo "Expected fixture source and output image" >&2; exit 2; }
    fixture=$1
    disk=$2
    debugfs=$(find_e2fs_tool debugfs)
    fixture_elf=$(mktemp /tmp/gabix-arm-init.XXXXXX)
    trap 'rm -f "$fixture_elf"' EXIT INT TERM
    rustc \
        --target armv7a-none-eabihf \
        --edition 2021 \
        -C panic=abort \
        -C relocation-model=static \
        -C link-arg=-T"$repo_root/tests/fixtures/armv7-user.ld" \
        -C link-arg=-z \
        -C link-arg=max-page-size=0x1000 \
        -o "$fixture_elf" \
        "$repo_root/$fixture"
    create_root_fs "$disk" >/dev/null
    "$debugfs" -w -R "write $fixture_elf /init.elf" "$disk" >&2
    printf '%s\n' "$disk"
)

x86_disk() (
    [ "$#" -eq 2 ] || { echo "Expected fixture source and output image" >&2; exit 2; }
    fixture=$1
    disk=$2
    debugfs=$(find_e2fs_tool debugfs)
    fixture_elf=$(mktemp /tmp/gabix-x86-init.XXXXXX)
    trap 'rm -f "$fixture_elf"' EXIT INT TERM
    rustc --target x86_64-unknown-none --edition 2021 \
        -C relocation-model=static \
        -C opt-level=s -C strip=symbols \
        -o "$fixture_elf" "$repo_root/$fixture"
    create_root_fs "$disk" >/dev/null
    "$debugfs" -w -R "write $fixture_elf /init.elf" "$disk" >&2
    printf '%s\n' "$disk"
)
