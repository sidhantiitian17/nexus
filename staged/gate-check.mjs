// staged/gate-check.mjs — fail-closed check that a Nexus bridge has a bundle gate armed.
export function bundleGateArmed(pingResp, expectedId = null) {
  const bundle = pingResp?.result?.bundle ?? null;
  if (!bundle || typeof bundle !== "object") {
    return { armed: false, detail: "bridge not gated: ping.bundle=null (start bridge with --bundle)", bundleId: null };
  }
  const bundleId = typeof bundle.id === "string" && bundle.id ? bundle.id : null;
  if (!bundleId) {
    return { armed: false, detail: "bridge not gated: ping.bundle missing id (start bridge with --bundle)", bundleId: null };
  }
  if (expectedId && bundleId !== expectedId) {
    return { armed: false, detail: `bridge bundle mismatch: ping.bundle.id=${bundleId} expected=${expectedId}`, bundleId };
  }
  return { armed: true, detail: `bundle=${bundleId}`, bundleId };
}
