# Part of try-picture.sh: how the data rate of an "Automatic" stream follows a
# link of a given speed. WBEAM_TEST_LINK is none, a rate of tc (10mbit) or gaps
# (6 Mbit/s and free by turns); WBEAM_TEST_DEVICE_FPS plays a slow device and
# WBEAM_TEST_SECONDS says how long. The limit starts after the first 10 s.
seconds="${WBEAM_TEST_SECONDS:-70}"
# A replaced netem keeps its rate unless another one is named.
netem() { tc qdisc replace dev lo parent 1:4 handle 40: netem delay 5ms limit 100 rate "${1:-10gbit}"; }
netem
stream="${WBEAM_TEST_RELAY:-5000}"
if [[ "$stream" != 5000 ]]; then python3 "$here/buffering_relay.py" "$stream" 5000 & fi
python3 "$here/picture_client.py" "$stream" $key "$seconds" --series $log/series.jsonl \
  --report "http://127.0.0.1:5001/v1/client-metrics?$session" \
  ${WBEAM_TEST_DEVICE_FPS:+--device-fps $WBEAM_TEST_DEVICE_FPS} > $log/client.json 2> $log/client.log &
client=$!
until_true eval '[[ "$(displays)" == 2 ]]'
python3 -W ignore "$here/touch_window.py" "$seconds" ${WBEAM_TEST_WINDOW:-busy} > $log/window.txt 2> $log/window.log &

: > $log/state.jsonl
now=""
for ((t = 1; t < seconds; t++)); do
  sleep 1
  want=none
  if ((t >= 10)); then
    want="$link"
    if [[ "$link" == gaps ]]; then
      if (((t - 10) % 30 < 15)); then want=6mbit; else want=none; fi
    fi
  fi
  if [[ "$want" != "$now" ]]; then
    now="$want"
    if [[ "$want" == none ]]; then netem; else netem "$want"; fi
  fi
  rate="$(sed 's/\x1b\[[0-9;]*m//g' ~/.local/state/wbeam/logs/wbeamd-rust.log.* | grep -a 'data rate changed' | tail -1 | grep -ao ' kbps=[0-9]*' | grep -o '[0-9]*$' || true)"
  ask "http://127.0.0.1:5001/v1/metrics?$session" > $log/metrics.json
  python3 - "$t" "$want" "${rate:-0}" $log/metrics.json >> $log/state.jsonl <<'PY'
import json, sys
metrics = json.load(open(sys.argv[4]))["metrics"]
kpi = metrics["kpi"]
print(json.dumps([int(sys.argv[1]), sys.argv[2], int(sys.argv[3]),
                  round(kpi["e2e_latency_ms_p50"]), round(kpi["e2e_latency_ms_p95"]),
                  metrics["adaptive_action"], metrics["adaptive_reason"]]))
PY
done
wait $client || true

python3 - $log/start.json $log/series.jsonl $log/state.jsonl <<'PY'
import json, sys
start = json.load(open(sys.argv[1]))["active_config"]["bitrate_kbps"]
seen = {row[0]: row for row in map(json.loads, open(sys.argv[2]))}
state = {row[0]: row for row in map(json.loads, open(sys.argv[3]))}
mean = lambda values: round(sum(values) / len(values)) if values else "-"
print("  t   link     rate  fps  kbit/s  waited p50/p95   shown p50/p95  last change")
for first in range(0, max(seen) + 1, 5):
    rows = [seen[t] for t in range(first, first + 5) if t in seen]
    last = [state[t] for t in range(first, first + 5) if t in state]
    if not rows or not last:
        continue
    _, link, rate, p50, p95, action, reason = last[-1]
    delays = [(row[3], row[4]) for row in rows if row[3] is not None]
    print(f"{first:3} {link:>6} {rate or start:8} {mean([row[1] for row in rows]):4} {mean([row[2] for row in rows]):7}"
          f"  {mean([d[0] for d in delays]):>6}/{max([d[1] for d in delays], default='-'):<6}"
          f"  {p50:>5}/{p95:<6} {action} {reason[:60]}")
# Each time a limit comes: the worst delay, and from when on it stayed short.
for begin in [t for t in sorted(state) if state[t][1] != "none" and state.get(t - 1, [0, "none"])[1] == "none"]:
    end = begin
    while end + 1 in state and state[end + 1][1] != "none":
        end += 1
    phase = [(t, seen[t]) for t in range(begin, end + 1) if t in seen and seen[t][4] is not None]
    late = [t for t, row in phase if row[4] >= 200]
    if phase:
        print(f"limit at {begin}s for {end - begin + 1}s: worst {max(row[4] for _, row in phase)} ms,"
              f" under 200 ms from {max(late) + 1 - begin if late else 0}s on,"
              f" {mean([row[2] for _, row in phase])} kbit/s, {mean([row[1] for _, row in phase])} fps")
free = [row for t, row in seen.items() if t in state and state[t][1] == "none" and t > 2 and row[4] is not None]
if free:
    print(f"free: p95 {sorted(row[4] for row in free)[len(free) * 9 // 10]} ms in nine of ten seconds,"
          f" {mean([row[2] for row in free])} kbit/s, {mean([row[1] for row in free])} fps")
PY
echo "rate changes:"
sed 's/\x1b\[[0-9;]*m//g' ~/.local/state/wbeam/logs/wbeamd-rust.log.* |
  sed -n 's/^.*T\([0-9:]\{8\}\).*data rate changed run_id=[0-9]* /\1 /p'
