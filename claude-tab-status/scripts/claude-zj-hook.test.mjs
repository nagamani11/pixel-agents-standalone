import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync, readFileSync, rmSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
import test from 'node:test';

for (const [script, sink] of [['claude-zj-hook.sh', 'spool'], ['../../agenttab/AgentTAB/Resources/hook.sh', 'nc']]) {
  test(`${script} preserves child identity and background work`, () => {
    const dir = mkdtempSync(join(tmpdir(), 'agenttab-hook-test-'));
    const session = `hooktest-${process.pid}`;
    const spool = `/tmp/claude-tab-status/spool/${session}.jsonl`;
    try {
      // Any zellij CLI call from a hook re-broadcasts all tab state to every plugin.
      writeFileSync(join(dir, 'zellij'), '#!/bin/sh\ntouch "$HOOK_CAPTURE.zellij"\n', { mode: 0o755 });
      writeFileSync(join(dir, 'nc'), '#!/bin/sh\ncat > "$HOOK_CAPTURE.nc"\n', { mode: 0o755 });
      for (const background_tasks of [undefined, [], [{ id: 'child-b', type: 'subagent', status: 'running' }]]) {
        rmSync(spool, { force: true });
        const capture = join(dir, 'capture');
        const result = spawnSync('bash', [new URL(script, import.meta.url).pathname], {
          input: JSON.stringify({ hook_event_name: 'SubagentStop', session_id: 'parent', agent_id: 'child-a', background_tasks }),
          encoding: 'utf8',
          env: { ...process.env, PATH: `${dir}:${process.env.PATH}`, ZELLIJ_PANE_ID: '69', ZELLIJ_SESSION_NAME: session, HOOK_CAPTURE: capture },
        });
        assert.equal(result.status, 0, result.stderr);
        const lines = readFileSync(sink === 'spool' ? spool : `${capture}.nc`, 'utf8').trim().split('\n');
        assert.equal(lines.length, 1);
        const payload = JSON.parse(lines[0]);
        assert.equal(payload.agent_id, 'child-a');
        assert.deepEqual(payload.background_tasks, background_tasks ?? null);
        assert.ok(!existsSync(`${capture}.zellij`), `${script} must not call zellij`);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
      rmSync(spool, { force: true });
    }
  });
}
