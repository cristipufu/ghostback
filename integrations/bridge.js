// Runs inside the agent's existing runtime; no shell, transcript, or model access.
import { spawn } from "node:child_process";

const config = __GRAVEYARD_CONFIG__;

function reporter(agent) {
  let pending;
  let running = false;
  let stopped = false;
  let last = "";
  let sentAt = 0;
  let failures = 0;
  let retryAt = 0;
  let child;
  // Only a session Graveyard launched carries both. Any other session never spawns the helper.
  const active = Boolean(process.env.GRAVEYARD_TERMINAL_KEY && process.env.GRAVEYARD_HOST_KEY);

  function send(payload) {
    if (!active || stopped) return;
    const body = JSON.stringify({ ...payload, owner_pid: process.pid });
    if (!running && !pending && body === last && Date.now() - sentAt < 30000) return;
    pending = { body, tick: process.hrtime.bigint().toString() };
    drain();
  }
  function drain() {
    if (running || stopped || !pending) return;
    // After a failure, wait before trying again: 2 s, 4 s, ... up to 30 s.
    if (Date.now() < retryAt) return;
    const { body, tick } = pending;
    pending = undefined;
    if (body === last && Date.now() - sentAt < 30000) return;
    running = true;
    try {
      child = spawn(config.binary, ["--state-dir", config.state, "hook", agent], {
        stdio: ["pipe", "ignore", "ignore"],
      });
      const timer = setTimeout(() => child?.kill("SIGKILL"), 12000);
      timer.unref?.();
      let finished = false;
      const finish = (ok) => {
        if (finished) return;
        finished = true;
        clearTimeout(timer);
        child = undefined;
        running = false;
        if (ok) {
          last = body; sentAt = Date.now(); failures = 0; retryAt = 0;
        } else {
          failures += 1;
          retryAt = Date.now() + Math.min(30000, 1000 * 2 ** failures);
          // Keep the newest observation so it is sent once the wait is over.
          if (!pending) pending = { body, tick };
        }
        if (pending) drain();
      };
      child.on("error", () => finish(false));
      child.on("close", code => finish(code === 0));
      child.stdin.on("error", () => {}); // Closed input must never crash the agent.
      child.stdin.end(JSON.stringify({ ...JSON.parse(body), observed_ns: tick }));
    } catch { running = false; }
  }
  return {
    send,
    // True while an observation is being delivered or is waiting to be.
    busy: () => running || Boolean(pending),
    stop() {
      stopped = true;
      pending = undefined;
      // Do not kill an in-flight capture on shutdown: its transaction may be committing.
    },
  };
}
