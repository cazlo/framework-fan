#!/usr/bin/env bash

set -euo pipefail

usage() {
    echo "usage: install-systemd.sh --fand PATH --fanctl PATH --config PATH [--root ABSOLUTE_STAGING_ROOT]" >&2
    exit 2
}

die() {
    echo "install-systemd.sh: error: $*" >&2
    exit 1
}

fand=
fanctl=
config=
root=
while (($# > 0)); do
    case "$1" in
        --fand)
            (($# >= 2)) || usage
            fand=$2
            shift 2
            ;;
        --fanctl)
            (($# >= 2)) || usage
            fanctl=$2
            shift 2
            ;;
        --config)
            (($# >= 2)) || usage
            config=$2
            shift 2
            ;;
        --root)
            (($# >= 2)) || usage
            root=$2
            shift 2
            ;;
        *) usage ;;
    esac
done

[[ -n "$fand" && -n "$fanctl" && -n "$config" ]] || usage
[[ -f "$fand" ]] || die "framework-fand binary not found: $fand"
[[ -f "$fanctl" ]] || die "framework-fanctl binary not found: $fanctl"
[[ -f "$config" && ! -L "$config" ]] || die "configuration must be a regular, non-symlink file: $config"

staging=false
if [[ -n "$root" ]]; then
    [[ "$root" = /* && "$root" != / ]] || die "--root must be an absolute staging path other than /"
    mkdir -p -- "$root"
    staging=true
elif [[ $(id -u) -ne 0 ]]; then
    die "live installation must run as root (use the Make target, which invokes sudo)"
fi

if ! $staging; then
    systemctl is-active --quiet framework-fan.service &&
        die "framework-fan.service is active; stop it separately before installing"
    pgrep -x framework-fand >/dev/null &&
        die "a framework-fand process is running; stop it separately before installing"
fi

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$script_dir/.." && pwd)

destination() {
    printf '%s%s' "$root" "$1"
}

sysusers_dest=$(destination /usr/lib/sysusers.d/framework-fan.conf)
unit_dest=$(destination /usr/lib/systemd/system/framework-fan.service)
udev_dest=$(destination /usr/lib/udev/rules.d/70-framework-fan.rules)
sleep_hook_dest=$(destination /usr/lib/systemd/system-sleep/framework-fan)
fand_dest=$(destination /usr/local/bin/framework-fand)
fanctl_dest=$(destination /usr/local/bin/framework-fanctl)
config_dest=$(destination /etc/framework-fan/config.toml)

install -D -m 0644 -- "$repo_root/systemd/framework-fan.sysusers" "$sysusers_dest"
if ! $staging; then
    systemd-sysusers "$sysusers_dest"
fi

install -D -m 0755 -- "$fand" "$fand_dest"
install -D -m 0755 -- "$fanctl" "$fanctl_dest"
install -D -m 0644 -- "$repo_root/systemd/framework-fan.service" "$unit_dest"
install -D -m 0644 -- "$repo_root/udev/70-framework-fan.rules" "$udev_dest"
install -D -m 0755 -- "$repo_root/systemd/framework-fan-sleep" "$sleep_hook_dest"

if [[ -e "$config_dest" || -L "$config_dest" ]]; then
    [[ -f "$config_dest" && ! -L "$config_dest" ]] || die "refusing non-regular existing configuration: $config_dest"
    echo "preserving existing configuration: $config_dest"
    if ! $staging; then
        read -r config_owner config_group config_mode < <(stat -c '%U %G %a' "$config_dest")
        [[ "$config_owner" == root && "$config_group" == framework-fan && "$config_mode" == 640 ]] ||
            die "existing configuration must be root:framework-fan mode 0640 (found $config_owner:$config_group mode $config_mode)"
        "$fanctl_dest" validate --config "$config_dest"
    fi
elif $staging; then
    install -D -m 0640 -- "$config" "$config_dest"
else
    "$fanctl" validate --config "$config"
    install -D -o root -g framework-fan -m 0640 -- "$config" "$config_dest"
fi

if $staging; then
    echo "staged system-service files under $root; service not enabled or started"
    exit 0
fi

systemd-analyze verify "$unit_dest"
udevadm verify "$udev_dest"
systemctl daemon-reload
udevadm control --reload-rules
udevadm trigger --name-match=/dev/cros_ec --action=change --settle

[[ -c /dev/cros_ec ]] || die "/dev/cros_ec is not present after the udev reload"
read -r device_group device_mode < <(stat -c '%G %a' /dev/cros_ec)
[[ "$device_group" == framework-fan && "$device_mode" == 660 ]] ||
    die "/dev/cros_ec must be group framework-fan mode 0660 (found group $device_group mode $device_mode)"

if command -v getfacl >/dev/null; then
    named_user_acls=$(getfacl -cp -- /dev/cros_ec | awk -F: '$1 == "user" && $2 != "" { print $2 }')
    if [[ -n "$named_user_acls" ]]; then
        echo "WARNING: /dev/cros_ec still grants named-user ACL access to:" >&2
        echo "$named_user_acls" >&2
        echo "remove and re-check those grants before activating the system service" >&2
    fi
else
    echo "WARNING: getfacl is unavailable; inspect /dev/cros_ec ACLs before activation" >&2
fi

echo "installed framework-fan system-service assets"
echo "the service was not enabled or started"
echo "review with: systemctl cat framework-fan.service"
echo "review device ACLs with: getfacl /dev/cros_ec"
