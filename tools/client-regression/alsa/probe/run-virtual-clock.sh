#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 2 || ! $1 =~ ^sha256:[0-9a-f]{64}$ ]]; then
    echo "usage: $0 IMAGE_SHA256 PHASE" >&2
    exit 2
fi
image=$1
phase=$2
case "$phase" in
    markers|swapped|silence-a|silence-b) ;;
    *) echo "unknown phase: $phase" >&2; exit 2 ;;
esac

loop_alias=$(readlink /proc/asound/Loopback)
dummy_alias=$(readlink /proc/asound/Dummy)
if [[ ! $loop_alias =~ ^card[0-9]+$ || ! $dummy_alias =~ ^card[0-9]+$ ]]; then
    echo "unexpected ALSA card aliases" >&2
    exit 1
fi
loop_index=${loop_alias#card}
dummy_index=${dummy_alias#card}
timer_file=/proc/asound/Loopback/timer_source
original_timer=$(cat "$timer_file")
if [[ -n $original_timer ]]; then
    echo "loopback timer source is already set; refusing to replace it" >&2
    exit 1
fi
if [[ $(cat /sys/module/snd_dummy/parameters/hrtimer) != Y ]]; then
    echo "dummy high-resolution timer is not enabled" >&2
    exit 1
fi

control_loop=/dev/snd/controlC$loop_index
control_dummy=/dev/snd/controlC$dummy_index
pcms=(
    "/dev/snd/pcmC${loop_index}D0c" "/dev/snd/pcmC${loop_index}D0p"
    "/dev/snd/pcmC${loop_index}D1c" "/dev/snd/pcmC${loop_index}D1p"
    "/dev/snd/pcmC${dummy_index}D0p"
)
group=$(stat -c %g "$control_loop")
for device in "$control_loop" "$control_dummy" "${pcms[@]}"; do
    if [[ ! -c $device || $(stat -c %g "$device") != "$group" ]]; then
        echo "missing virtual device or inconsistent group: $device" >&2
        exit 1
    fi
done

check_pcm_owners() {
    local output status
    if output=$(sudo -A fuser "${pcms[@]}" 2>&1); then
        echo "PCM endpoints already have owners: $output" >&2
        return 1
    else
        status=$?
        if [[ $status != 1 || -n $output ]]; then
            echo "cannot establish PCM ownership: status=$status $output" >&2
            return 1
        fi
    fi
}

check_pcm_owners
docker image inspect "$image" >/dev/null
container_id=
timer_changed=0

cleanup() {
    local result=$?
    trap - EXIT HUP INT TERM
    set +e
    if [[ -n $container_id ]]; then
        local running
        running=$(docker inspect --format '{{.State.Running}}' "$container_id")
        if [[ $? != 0 ]]; then
            echo "cleanup_failure: cannot inspect probe container $container_id" >&2
            result=1
        elif [[ $running == true ]]; then
            if ! timeout 15s docker stop --time 2 "$container_id"; then
                echo "cleanup_failure: cannot stop probe container $container_id" >&2
                result=1
            fi
        fi
        if ! timeout 15s docker rm "$container_id"; then
            echo "cleanup_failure: cannot remove probe container $container_id" >&2
            result=1
        fi
    fi
    if [[ $timer_changed == 1 ]]; then
        if ! printf '%s\n' "$original_timer" | sudo -A tee "$timer_file" >/dev/null; then
            echo "cleanup_failure: cannot restore loopback timer source" >&2
            result=1
        elif [[ $(cat "$timer_file") != "$original_timer" ]]; then
            echo "cleanup_failure: loopback timer source differs after restoration" >&2
            result=1
        else
            echo "cleanup: restored original loopback timer source"
        fi
    fi
    if ! check_pcm_owners; then
        echo "cleanup_failure: PCM ownership after teardown is indeterminate or busy" >&2
        result=1
    else
        echo "cleanup: virtual PCM endpoints have no observed owners"
    fi
    exit "$result"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

echo "host: loopback=$loop_alias dummy=$dummy_alias audio_group=$group image=$image phase=$phase"
timer_changed=1
printf '%s\n' "hw:Dummy,0,0" | sudo -A tee "$timer_file" >/dev/null
if [[ $(cat "$timer_file") != "hw:Dummy,0,0" ]]; then
    echo "loopback timer source did not take effect" >&2
    exit 1
fi
echo "host: loopback timer source set to hw:Dummy,0,0"

container_id=$(docker create --name "rtjam-alsa-clock-probe-$$" \
    --pull never --network none --read-only --user 65534:65534 \
    --group-add "$group" --cap-drop ALL --security-opt no-new-privileges \
    --pids-limit 32 --memory 128m \
    --device "$control_loop" --device "${pcms[0]}" --device "${pcms[1]}" \
    --device "${pcms[2]}" --device "${pcms[3]}" \
    --device "$control_dummy" --device "${pcms[4]}" \
    --entrypoint /usr/local/bin/pcm-stream "$image" \
    hw:Loopback,0,0 hw:Loopback,1,0 hw:Loopback,1,1 hw:Loopback,0,1 \
    "$phase" hw:Dummy,0,0)
timeout 30s docker start -a "$container_id"
