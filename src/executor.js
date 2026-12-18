import { ErrorCode, NexusError, toNexusError } from './errors.js';
import { elapsedMs, nowNs } from './metrics.js';
import { validateCommand } from './protocol.js';
import { substituteParams } from './replay.js';

/**
 * Deterministic command executor enforcing deadlines, zero automatic side-effect retries,
 * zero model calls, bounded responses, and stable errors.
 */
export class NexusExecutor {
  /**
   * @param {import('./driver-playwright.js').PlaywrightBrowserDriver | import('./driver-mock.js').MockBrowserDriver} driver
   */
  constructor(driver) {
    this.driver = driver;
    this.modelCalls = 0;
    this.closed = false;
  }

  /**
   * Executes one raw command object with strict deadline enforcement.
   * @param {unknown} rawCmd
   */
  async execute(rawCmd) {
    const totalStart = nowNs();
    let cmdId = null;
    let opName = null;

    try {
      const cmd = validateCommand(rawCmd);
      cmdId = cmd.id;
      opName = cmd.op;

      if (this.closed && cmd.op !== 'exit') {
        throw new NexusError(ErrorCode.SESSION_CLOSED, 'Executor session is closed');
      }

      if (cmd.op === 'ping') {
        return this._ok(cmdId, 'ping', { pong: true, ...this.driver.getInfo(), modelCalls: this.modelCalls }, totalStart, 0, 0);
      }

      if (cmd.op === 'exit') {
        const dStart = nowNs();
        await this.close();
        const dispatchMs = elapsedMs(dStart);
        return this._ok(cmdId, 'exit', { exited: true }, totalStart, dispatchMs, 0);
      }

      if (cmd.op === 'replay') {
        return await this._executeReplay(cmd, totalStart);
      }

      const execPromise = this._dispatchToDriver(cmd);
      const out = await this._withDeadline(execPromise, cmd.timeoutMs, cmd.op);

      return this._ok(
        cmdId,
        opName,
        out.data,
        totalStart,
        out.dispatchMs ?? 0,
        out.confirmMs ?? 0
      );
    } catch (err) {
      const nexusErr = toNexusError(err);
      return {
        ok: false,
        id: cmdId,
        op: opName,
        error: nexusErr.toJSON(),
        modelCalls: this.modelCalls,
        timing: {
          totalMs: elapsedMs(totalStart),
          dispatchMs: null,
          confirmMs: null,
        },
      };
    }
  }

  async _dispatchToDriver(cmd) {
    switch (cmd.op) {
      case 'navigate':
        return this.driver.navigate(cmd);
      case 'discover':
        return this.driver.discover(cmd);
      case 'click':
        return this.driver.click(cmd);
      case 'fill':
        return this.driver.fill(cmd);
      case 'press':
        return this.driver.press(cmd);
      case 'extract':
        return this.driver.extract(cmd);
      case 'wait':
        return this.driver.wait(cmd);
      case 'assert':
        return this.driver.assert(cmd);
      case 'reset':
        return this.driver.reset(cmd);
      default:
        throw new NexusError(ErrorCode.UNSUPPORTED_OP, `Unsupported operation "${cmd.op}"`);
    }
  }

  /**
   * Executes a deterministic batch replay with parameter substitution and stop-on-failure.
   * Never invokes model calls.
   */
  async _executeReplay(cmd, totalStart) {
    const stepResults = [];
    for (let i = 0; i < cmd.steps.length; i++) {
      let materialized;
      try {
        materialized = substituteParams(cmd.steps[i], cmd.params);
        if (
          materialized &&
          typeof materialized === 'object' &&
          !Array.isArray(materialized) &&
          typeof materialized.op === 'string' &&
          materialized.op.trim().toLowerCase() === 'replay'
        ) {
          throw new NexusError(ErrorCode.MALFORMED_INPUT, 'Nested replay steps are not allowed');
        }
      } catch (err) {
        const nexusErr = toNexusError(err, ErrorCode.MALFORMED_INPUT);
        if (cmd.stopOnFailure) {
          throw new NexusError(
            nexusErr.code,
            `Replay stopped at step ${i + 1}: ${nexusErr.message}`,
            { failedStep: i + 1, cause: nexusErr.toJSON(), completedSteps: i }
          );
        }
        stepResults.push({ step: i + 1, ok: false, error: nexusErr.toJSON() });
        continue;
      }

      const res = await this.execute(materialized);
      stepResults.push({ step: i + 1, ...res });
      if (!res.ok && cmd.stopOnFailure) {
        throw new NexusError(
          res.error.code,
          `Replay stopped at step ${i + 1} (${res.op || 'unknown'}): ${res.error.message}`,
          {
            failedStep: i + 1,
            op: res.op,
            cause: res.error,
            completedSteps: i,
          }
        );
      }
    }

    return this._ok(
      cmd.id,
      'replay',
      {
        stepsTotal: cmd.steps.length,
        stepsCompleted: stepResults.length,
        modelCalls: 0,
        steps: stepResults,
      },
      totalStart,
      0,
      0
    );
  }

  /**
   * @template T
   * @param {Promise<T>} promise
   * @param {number} timeoutMs
   * @param {string} op
   * @returns {Promise<T>}
   */
  async _withDeadline(promise, timeoutMs, op) {
    let timer;
    const timeoutPromise = new Promise((_, reject) => {
      timer = setTimeout(() => {
        reject(new NexusError(ErrorCode.TIMEOUT, `Operation "${op}" exceeded deadline of ${timeoutMs}ms`));
      }, timeoutMs);
    });
    try {
      return await Promise.race([promise, timeoutPromise]);
    } finally {
      clearTimeout(timer);
    }
  }

  _ok(id, op, result, totalStart, dispatchMs, confirmMs) {
    return {
      ok: true,
      id,
      op,
      result,
      modelCalls: this.modelCalls,
      timing: {
        totalMs: elapsedMs(totalStart),
        dispatchMs,
        confirmMs,
      },
    };
  }

  async close() {
    if (this.closed) return;
    this.closed = true;
    await this.driver.close();
  }
}
