#!/bin/bash
# DeepSWE on this Linux machine with Docker: `bench.sh prepare CDECK CLAUDE`, then `bench.sh run ARM MODEL EFFORT JOB TASKS...`,
# `bench.sh way` in between keeps the way to the models open. Everything is kept under $SWE (default ~/swe).
set -e
HERE=$(cd "$(dirname "$0")" && pwd)
SWE=${SWE:-$HOME/swe}
case "$1" in
  prepare)
    mkdir -p "$SWE/bench/bin" "$SWE/bench/way" "$SWE/jobs"
    rustc -O -C target-feature=+crt-static --target x86_64-unknown-linux-musl -o "$SWE/bench/bin/relay" "$HERE/relay.rs"
    install -m 755 "$2" "$SWE/bench/bin/cdeck"
    install -m 644 /etc/ssl/certs/ca-certificates.crt "$SWE/bench/roots.crt"
    install -m 755 "$3" "$SWE/bench/bin/claude"
    cp "$HERE/enter.sh" "$SWE/bench/"
    [ -d "$SWE/venv" ] || uv venv -q --python 3.12 "$SWE/venv"
    uv pip install -q --python "$SWE/venv/bin/python" "harbor==${HARBOR:-0.31.0}"
    [ -d "$SWE/deep-swe" ] || git clone -q --depth 1 https://github.com/datacurve-ai/deep-swe "$SWE/deep-swe"
    ;;
  way)
    exec python3 "$HERE/way.py" "$SWE/bench/way/way.sock" "$2"
    ;;
  run)
    arm=$2 model=$3 effort=$4 job=$5
    shift 5
    picked=()
    for task in "$@"; do picked+=(--include-task-name "*$task"); done
    export SWE_MODELS=${SWE_MODELS:-$HOME/.cdeck/models.json} PYTHONPATH=$HERE
    exec "$SWE/venv/bin/harbor" run --path "$SWE/deep-swe/tasks" "${picked[@]}" --agent-import-path "agents:$arm" --model "$model" \
      --agent-kwarg "effort=$effort" --jobs-dir "$SWE/jobs" --job-name "$job" --n-concurrent "${AT_ONCE:-3}" --n-attempts "${ATTEMPTS:-1}" \
      --mounts "[{\"type\":\"bind\",\"source\":\"${BENCH_DIR:-$SWE/bench}\",\"target\":\"/opt/cdeck-bench\",\"read_only\":true}]" --yes
    ;;
  *)
    sed -n 2,4p "$0"
    exit 2
    ;;
esac
