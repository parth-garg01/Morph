#!/usr/bin/env bash
# Bootstrap a Morph cloud worker (GCP, or any SSH-reachable Linux box).
#
# Run it from your machine, piping it in over SSH; nothing to copy first:
#
#     ssh -i ~/.ssh/morph_gcp USER@HOST 'bash -s' < scripts/setup_gcp_worker.sh
#
# Idempotent: safe to re-run after a failure or to update the binaries.
#
# What it sets up, in the order that matters:
#   1. system packages, including iproute2 (`tc` is the network shaping tool)
#   2. the `morph`, `morph-shaperd` and `morph-demo` binaries
#   3. passwordless `sudo tc`, which the worker probe (`morph cloud`) checks
#   4. a self-check that proves shaping actually works on this box
#
# Step 4 is the point of the whole script: the worker is not "ready" until it
# has been shown to shape, not merely to accept the packages.
#
# Step 2 installs from a release when MORPH_RELEASE_URL points at a tarball
# from the release workflow, and otherwise builds from source. The repository
# is private, so a source build needs credentials on the worker (a deploy key
# or a token in MORPH_REPO).

set -euo pipefail

REPO="${MORPH_REPO:-https://github.com/morph-proj/morph.git}"
BRANCH="${MORPH_BRANCH:-main}"
WORKDIR="${MORPH_WORKDIR:-$HOME/morph}"
BIN_DIR="${MORPH_BIN_DIR:-$HOME/.cargo/bin}"
RELEASE_URL="${MORPH_RELEASE_URL:-}"

say() { printf '\n\033[36m==> %s\033[0m\n' "$1"; }
ok()  { printf '    \033[32mok\033[0m  %s\n' "$1"; }
bad() { printf '    \033[31mFAIL\033[0m %s\n' "$1"; }

say "1/4  System packages"
if command -v apt-get >/dev/null 2>&1; then
  sudo apt-get update -qq
  # iproute2 provides tc; build-essential is the linker a source build needs.
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
    git curl ca-certificates iproute2 build-essential >/dev/null
elif command -v dnf >/dev/null 2>&1; then
  sudo dnf install -y -q git curl ca-certificates iproute gcc >/dev/null
else
  bad "no apt-get or dnf; install git, curl, iproute2 and a C toolchain yourself"
  exit 1
fi
ok "git, curl, iproute2 and a linker"

say "2/4  Morph binaries"
mkdir -p "$BIN_DIR"
if [ -n "$RELEASE_URL" ]; then
  tmp="$(mktemp -d)"
  curl -fsSL "$RELEASE_URL" | tar -xz -C "$tmp"
  for b in morph morph-shaperd morph-demo; do
    found="$(find "$tmp" -type f -name "$b" | head -n 1)"
    if [ -n "$found" ]; then
      install -m 0755 "$found" "$BIN_DIR/$b"
    fi
  done
  rm -rf "$tmp"
  ok "installed from $RELEASE_URL into $BIN_DIR"
else
  if ! command -v cargo >/dev/null 2>&1 && [ ! -x "$HOME/.cargo/bin/cargo" ]; then
    curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null
  fi
  export PATH="$HOME/.cargo/bin:$PATH"
  if [ -d "$WORKDIR/.git" ]; then
    git -C "$WORKDIR" fetch --quiet origin "$BRANCH"
    git -C "$WORKDIR" checkout --quiet "$BRANCH"
    git -C "$WORKDIR" reset --hard --quiet "origin/$BRANCH"
    ok "updated $WORKDIR to origin/$BRANCH"
  else
    git clone --quiet --branch "$BRANCH" "$REPO" "$WORKDIR"
    ok "cloned $REPO into $WORKDIR"
  fi
  root="$(dirname "$BIN_DIR")"
  for crate in morph-cli morph-shaperd morph-corpus; do
    cargo install --quiet --locked --root "$root" --path "$WORKDIR/crates/$crate"
  done
  ok "built from source into $BIN_DIR"
fi
MORPH="$BIN_DIR/morph"
if [ ! -x "$MORPH" ]; then
  bad "$MORPH is missing after the install"
  exit 1
fi

say "3/4  Passwordless sudo for tc"
# Morph shapes the network with `tc`, which needs root. An interactive sudo
# prompt would hang a non-interactive SSH run forever, so grant just this one
# command rather than leaving the trial to stall.
TC_BIN="$(command -v tc || echo /sbin/tc)"
RULE="$(whoami) ALL=(ALL) NOPASSWD: $TC_BIN"
if ! sudo grep -qsF "$RULE" /etc/sudoers.d/morph-tc 2>/dev/null; then
  echo "$RULE" | sudo tee /etc/sudoers.d/morph-tc >/dev/null
  sudo chmod 0440 /etc/sudoers.d/morph-tc
fi
ok "granted: $RULE"

say "3b/4  A delegated cgroup for CPU and memory limits (opt-in)"
# Morph only writes cpu.max and memory.max into a cgroup it was explicitly
# pointed at (MORPH_CGROUP_PATH); it never touches the root cgroup. Create one
# owned by this user so quota and memory profiles are REPRODUCED here, not
# hinted. The helper service is the other route: `morph helper install` prints
# a systemd unit for it.
CG="/sys/fs/cgroup/morph"
if [ -d /sys/fs/cgroup ] && [ -f /sys/fs/cgroup/cgroup.controllers ]; then
  sudo mkdir -p "$CG" 2>/dev/null || true
  sudo chown -R "$(whoami)" "$CG" 2>/dev/null || true
  if echo "+cpu +memory" | sudo tee /sys/fs/cgroup/cgroup.subtree_control >/dev/null 2>&1 \
     && [ -w "$CG/cgroup.procs" ]; then
    ok "cgroup $CG is writable; export MORPH_CGROUP_PATH=$CG before running"
  else
    bad "could not delegate $CG; CPU quota and memory limits will be hints only"
  fi
else
  bad "no cgroup v2 at /sys/fs/cgroup; CPU quota and memory limits will be hints only"
fi

say "4/4  Proving the box can actually shape traffic"
# The whole reason for a worker: if this fails, network experiments cannot run
# here no matter what else is installed.
if sudo -n "$TC_BIN" qdisc add dev lo root netem delay 100ms 2>/dev/null; then
  sudo -n "$TC_BIN" qdisc del dev lo root 2>/dev/null || true
  ok "netem applied and removed on lo"
else
  bad "cannot apply netem on lo; network experiments will NOT work here"
  echo "    check that the kernel has sch_netem: sudo modprobe sch_netem"
  exit 1
fi

# And that the binary answers, which is what `morph cloud` probes for.
if version="$("$MORPH" version --json 2>/dev/null)"; then
  ok "morph answers: $version"
else
  bad "$MORPH version --json failed"
  exit 1
fi
"$MORPH" doctor --no-network || true

# Native shaping goes through the helper, morph-shaperd. It is reachable when
# this user has passwordless sudo for it (the default on a GCP VM) or when it
# runs as a service: `morph helper install` prints the unit. Without it runs
# still work, through the user-space proxy, and say so in their fidelity.
"$MORPH" helper status || true

printf '\n\033[32mWorker ready.\033[0m Point Morph at it with:\n\n'
printf '    export MORPH_CLOUD_HOST=%s\n' "$(hostname -I 2>/dev/null | awk '{print $1}')"
printf '    export MORPH_CLOUD_USER=%s\n' "$(whoami)"
printf '    export MORPH_CLOUD_SSH_KEY=~/.ssh/morph_gcp\n\n'
printf 'or, in morph.yaml (keep host and user out of a committed file):\n\n'
printf '    cloud:\n'
printf '      provider: gcp\n'
printf '      binary: %s\n' "$MORPH"
printf '      workdir: %s\n\n' "$WORKDIR"
printf 'Runs only leave your machine with `morph run --cloud`.\n'
printf 'Note the host above is the INTERNAL ip; use the external one from the\n'
printf 'GCP console if you are connecting from outside the VPC.\n'
