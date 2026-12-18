/**
 * Monotonic high-resolution clock helpers and percentile statistics.
 */

/**
 * @returns {bigint}
 */
export function nowNs() {
  return process.hrtime.bigint();
}

/**
 * @param {bigint} startNs
 * @param {bigint} [endNs]
 * @returns {number}
 */
export function elapsedMs(startNs, endNs = process.hrtime.bigint()) {
  const diffNs = Number(endNs - startNs);
  return Number((diffNs / 1e6).toFixed(4));
}

/**
 * Computes nearest-rank percentile on a sorted ascending numeric array.
 * @param {number[]} sorted
 * @param {number} percentile - e.g. 50, 95, 99, 99.9
 * @returns {number}
 */
function nearestRank(sorted, percentile) {
  if (sorted.length === 0) return 0;
  const exact = (percentile * sorted.length) / 100;
  const rank = Math.ceil(exact - 1e-12);
  const idx = Math.min(sorted.length - 1, Math.max(0, rank - 1));
  return Number(sorted[idx].toFixed(4));
}

/**
 * Computes summary statistics from numeric samples with configurable unit suffix.
 * Percentiles require minimum sample counts (p50 >= 2, p95 >= 20, p99 >= 100, p99.9 >= 1000)
 * and are null when unsupported.
 * @param {number[]} samples
 * @param {number} [errors]
 * @param {'Ms' | 'Bytes'} [unitSuffix]
 */
function computeStats(samples, errors = 0, unitSuffix = 'Ms') {
  const count = samples.length;
  if (count === 0) {
    return {
      samples: 0,
      errors,
      [`min${unitSuffix}`]: null,
      [`mean${unitSuffix}`]: null,
      [`p50${unitSuffix}`]: null,
      [`p95${unitSuffix}`]: null,
      [`p99${unitSuffix}`]: null,
      [`p99_9${unitSuffix}`]: null,
      p99_9Supported: false,
      [`max${unitSuffix}`]: null,
    };
  }
  const sorted = [...samples].sort((a, b) => a - b);
  let sum = 0;
  for (let i = 0; i < count; i++) sum += sorted[i];
  const p50Supported = count >= 2;
  const p95Supported = count >= 20;
  const p99Supported = count >= 100;
  const p99_9Supported = count >= 1000;
  return {
    samples: count,
    errors,
    [`min${unitSuffix}`]: Number(sorted[0].toFixed(4)),
    [`mean${unitSuffix}`]: Number((sum / count).toFixed(4)),
    [`p50${unitSuffix}`]: p50Supported ? nearestRank(sorted, 50) : null,
    [`p95${unitSuffix}`]: p95Supported ? nearestRank(sorted, 95) : null,
    [`p99${unitSuffix}`]: p99Supported ? nearestRank(sorted, 99) : null,
    [`p99_9${unitSuffix}`]: p99_9Supported ? nearestRank(sorted, 99.9) : null,
    p99_9Supported,
    [`max${unitSuffix}`]: Number(sorted[count - 1].toFixed(4)),
  };
}

/**
 * Computes summary statistics from latency samples in milliseconds.
 * p99.9 is reported only when sample count >= 1000.
 * @param {number[]} samplesMs
 * @param {number} [errors]
 */
export function computeLatencyStats(samplesMs, errors = 0) {
  return computeStats(samplesMs, errors, 'Ms');
}

/**
 * Computes summary statistics from size samples in bytes.
 * p99.9 is reported only when sample count >= 1000.
 * @param {number[]} samplesBytes
 * @param {number} [errors]
 */
export function computeByteStats(samplesBytes, errors = 0) {
  return computeStats(samplesBytes, errors, 'Bytes');
}
