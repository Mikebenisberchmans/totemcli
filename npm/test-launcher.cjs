// Build a disposable host-only fixture. CI runs the same offline installer
// checks as a full release without uploading any binaries.
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'totemcli-pack-'));
try {
  const target = path.join(dir, 'bin', process.platform + '-' + process.arch);
  fs.mkdirSync(target, { recursive: true });
  fs.copyFileSync(process.argv[2], path.join(target, 'totemcli'));
  fs.copyFileSync(path.join(__dirname, 'run'), path.join(dir, 'bin/run'));
  fs.copyFileSync(path.join(__dirname, 'package.json'), path.join(dir, 'package.json'));
  const packed = execFileSync('npm', ['pack', '--ignore-scripts', '--offline', '--silent'], {
    cwd: dir, encoding: 'utf8'
  }).trim();
  execFileSync('sh', ['npm/smoke.sh', path.join(dir, packed)], { stdio: 'inherit' });
} finally {
  fs.rmSync(dir, { recursive: true, force: true });
}
