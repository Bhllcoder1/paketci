// paketci uçtan uca (E2E) testi: yerel anvil + EntryPoint v0.6 + paketci ikilisi.
// Yalnızca anvil'in HERKESE AÇIK test anahtarları kullanılır (yerel devnet).
// Kullanım: node run.mjs   (CARGO_TARGET_DIR=/mnt/m2data/paketci-target varsayılır)
import { spawn, execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync, existsSync, openSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  createPublicClient, createWalletClient, http, parseEther, encodeFunctionData,
  encodeAbiParameters, concat, toHex, defineChain, getAddress,
} from 'viem';
import { privateKeyToAccount } from 'viem/accounts';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..');
const require = createRequire(import.meta.url);
const art = (n) => JSON.parse(readFileSync(join(here, 'node_modules/@account-abstraction/contracts/artifacts', n + '.json'), 'utf8'));
const ANVIL = process.env.ANVIL_BIN || join(process.env.HOME, '.foundry/bin/anvil');
const BIN = join(process.env.CARGO_TARGET_DIR || '/mnt/m2data/paketci-target', 'release/paketci');
const RPC_PORT = 18545, BUNDLER = '127.0.0.1:34337';
const RPC = `http://127.0.0.1:${RPC_PORT}`, BURL = `http://${BUNDLER}`;

// anvil'in tanınmış test anahtarları (herkese açık; gerçek değer taşımaz)
const K = [
  '0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80', // bundler
  '0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d', // sahip 1
  '0x5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a', // yanlış imzacı
  '0x7c852118294e51e653712a81e05800f419141751be58f605c371e15141b007a6', // sahip 2
  '0x47e179ec197488593b187f80a00eb0da91f1b9d0b13f8733639f19c30a34926a', // sahip 3
];
const chain = defineChain({ id: 31337, name: 'anvil', nativeCurrency: { name: 'ETH', symbol: 'ETH', decimals: 18 }, rpcUrls: { default: { http: [RPC] } } });
const pub = createPublicClient({ chain, transport: http(RPC) });
const mk = (k) => { const account = privateKeyToAccount(k); return { account, w: createWalletClient({ account, chain, transport: http(RPC) }) }; };

const steps = [];
let procs = [];
const rec = (ad, ok, detay) => { steps.push({ ad, ok, detay }); console.log(`${ok ? 'GEÇTİ' : 'KALDI'} | ${ad}${detay ? ' | ' + detay : ''}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const cleanup = () => { for (const p of procs) { try { p.kill('SIGKILL'); } catch {} } procs = []; };
process.on('exit', cleanup);
process.on('SIGINT', () => { cleanup(); process.exit(130); });

function writeReport(extra = '') {
  const gec = steps.filter((s) => s.ok).length;
  let md = `# paketci E2E sonuçları\n\nTarih: ${new Date().toISOString()}\nOrtam: anvil (yerel devnet, chain-id 31337), EntryPoint v0.6 (@account-abstraction/contracts@0.6.0)\n\nÖzet: ${gec}/${steps.length} adım geçti.\n\n| # | Adım | Sonuç | Ayrıntı |\n|---|------|-------|---------|\n`;
  steps.forEach((s, i) => { md += `| ${i + 1} | ${s.ad} | ${s.ok ? 'GEÇTİ' : 'KALDI'} | ${String(s.detay ?? '').replace(/\|/g, '\\|').replace(/\n/g, ' ')} |\n`; });
  md += extra;
  if (existsSync(join(here, 'NOTLAR.md'))) md += '\n' + readFileSync(join(here, 'NOTLAR.md'), 'utf8');
  writeFileSync(join(here, 'SONUC.md'), md);
}

async function bundlerRpc(method, params) {
  const r = await fetch(BURL, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }) });
  return r.json();
}
async function waitReceipt(h, ms = 30000) {
  const t = Date.now();
  while (Date.now() - t < ms) {
    const j = await bundlerRpc('eth_getUserOperationReceipt', [h]);
    if (j.result) return j.result;
    await sleep(500);
  }
  return null;
}
const hex = (n) => toHex(n);
const wire = (u) => ({ ...u, nonce: hex(u.nonce), callGasLimit: hex(u.callGasLimit), verificationGasLimit: hex(u.verificationGasLimit), preVerificationGas: hex(u.preVerificationGas), maxFeePerGas: hex(u.maxFeePerGas), maxPriorityFeePerGas: hex(u.maxPriorityFeePerGas) });

async function main() {
  // (d-ön) ikili hazır mı? src bitene kadar bekle (en fazla ~40 dk)
  const t0 = Date.now();
  if (!process.env.SKIP_BUNDLER) {
    while (true) {
      let todo = 0;
      try { todo = Number(execFileSync('sh', ['-c', `cat ${root}/src/*.rs | grep -c 'todo!()' || true`]).toString().trim()); } catch {}
      if (todo === 0) {
        console.log('src tamam; derleniyor...');
        try {
          execFileSync('nice', ['-n', '10', 'cargo', 'build', '--release'], { cwd: root, env: { ...process.env, CARGO_TARGET_DIR: process.env.CARGO_TARGET_DIR || '/mnt/m2data/paketci-target' }, stdio: 'inherit' });
          break;
        } catch { console.log('derleme başarısız, tekrar denenecek'); }
      } else console.log(`src henüz bitmedi (todo!() = ${todo})`);
      if (Date.now() - t0 > 40 * 60 * 1000) { rec('paketci ikilisi derlendi', false, '40 dk içinde derlenemedi'); writeReport(); process.exit(1); }
      await sleep(120000);
    }
    rec('paketci ikilisi derlendi', existsSync(BIN), BIN);
  }

  // (a) anvil
  const alog = openSync(join(here, 'anvil.log'), 'w');
  const anvil = spawn(ANVIL, ['--chain-id', '31337', '--port', String(RPC_PORT), '--host', '127.0.0.1', '--silent'], { stdio: ['ignore', alog, alog] }); procs.push(anvil);
  for (let i = 0; i < 50; i++) { try { await pub.getChainId(); break; } catch { await sleep(200); } }
  rec('anvil başlatıldı (chain-id 31337)', (await pub.getChainId()) === 31337);

  // (b) deploy
  const b = mk(K[0]); const o1 = mk(K[1]);
  const epA = art('EntryPoint'), facA = art('SimpleAccountFactory'), accA = art('SimpleAccount');
  const dep = async (a, args = []) => {
    const h = await b.w.deployContract({ abi: a.abi, bytecode: a.bytecode, args });
    const r = await pub.waitForTransactionReceipt({ hash: h }); return r.contractAddress;
  };
  const EP = await dep(epA); const FAC = await dep(facA, [EP]);
  rec('EntryPoint + SimpleAccountFactory deploy edildi', !!EP && !!FAC && (await pub.getCode({ address: EP }))?.length > 2, `EP=${EP} FAC=${FAC}`);

  // yardımcılar
  const makeAccount = async (owner, salt = 0n) => {
    const addr = await pub.readContract({ address: FAC, abi: facA.abi, functionName: 'getAddress', args: [owner.account.address, salt] });
    const initCode = concat([FAC, encodeFunctionData({ abi: facA.abi, functionName: 'createAccount', args: [owner.account.address, salt] })]);
    return { addr, initCode, owner };
  };
  const fund = async (addr, eth) => { await pub.waitForTransactionReceipt({ hash: await b.w.sendTransaction({ to: addr, value: parseEther(eth) }) });  const h = await b.w.writeContract({ address: EP, abi: epA.abi, functionName: 'depositTo', args: [addr], value: parseEther(eth) }); await pub.waitForTransactionReceipt({ hash: h }); };
  const signOp = async (u, signer) => {
    const hash = await pub.readContract({ address: EP, abi: epA.abi, functionName: 'getUserOpHash', args: [u] });
    u.signature = await signer.account.signMessage({ message: { raw: hash } }); return hash;
  };
  const baseOp = (acc, nonce, dest, value) => ({
    sender: acc.addr, nonce, initCode: nonce === 0n ? acc.initCode : '0x',
    callData: encodeFunctionData({ abi: accA.abi, functionName: 'execute', args: [dest, value, '0x'] }),
    callGasLimit: 100000n, verificationGasLimit: 600000n, preVerificationGas: 60000n,
    maxFeePerGas: 3_000_000_000n, maxPriorityFeePerGas: 1_000_000_000n, paymasterAndData: '0x', signature: '0x',
  });
  const nonceOf = (addr) => pub.readContract({ address: EP, abi: epA.abi, functionName: 'getNonce', args: [addr, 0n] });

  // (c) hesap 1
  const A1 = await makeAccount(o1);
  await fund(A1.addr, '1');
  const dep1 = await pub.readContract({ address: EP, abi: epA.abi, functionName: 'balanceOf', args: [A1.addr] });
  const dest1 = getAddress('0x000000000000000000000000000000000000dEaD');
  const dest1Before = await pub.getBalance({ address: dest1 });
  const op1 = baseOp(A1, 0n, dest1, parseEther('0.01'));
  const h1 = await signOp(op1, o1);
  rec('hesap fonlandı, UserOp#1 (initCode, nonce 0) imzalandı', dep1 === parseEther('1') && op1.signature.length === 132, `hesap=${A1.addr} userOpHash=${h1}`);
  if (process.env.SKIP_BUNDLER) { rec('paketci adımları atlandı (SKIP_BUNDLER)', true, ''); writeReport(); return; }

  // (d) paketci
  const blog = openSync(join(here, 'paketci.log'), 'w');
  const bp = spawn(BIN, [], { stdio: ['ignore', blog, blog], env: { ...process.env, RPC_URL: RPC, ENTRY_POINT_ADDRESS: EP, BUNDLER_PRIVATE_KEYS: K[0], LISTEN: BUNDLER, BUNDLE_INTERVAL_MS: '3000', RUST_LOG: 'info' } }); procs.push(bp);
  let up = false;
  for (let i = 0; i < 50 && !up; i++) { try { const j = await bundlerRpc('eth_supportedEntryPoints', []); up = !!j.result; if (up) rec('paketci başladı, eth_supportedEntryPoints', getAddress(j.result[0]) === getAddress(EP), JSON.stringify(j.result)); } catch { await sleep(200); } }
  if (!up) { rec('paketci başladı', false, 'ulaşılamadı; bkz. e2e/paketci.log'); writeReport(); return; }
  const cid = await bundlerRpc('eth_chainId', []);
  rec('eth_chainId', cid.result === '0x7a69', JSON.stringify(cid));

  // (e) UserOp#1 gönder
  const s1 = await bundlerRpc('eth_sendUserOperation', [wire(op1), EP]);
  rec('eth_sendUserOperation #1 userOpHash döndü', s1.result?.toLowerCase() === h1.toLowerCase(), JSON.stringify(s1));
  const r1 = await waitReceipt(h1);
  rec('eth_getUserOperationReceipt #1 dahil edildi', !!r1 && r1.success === true, r1 ? `block=${r1.receipt?.blockNumber} tx=${r1.receipt?.transactionHash} success=${r1.success} actualGasUsed=${r1.actualGasUsed}` : 'receipt yok');
  const evOk = async (txh, uoh) => { const rc = await pub.getTransactionReceipt({ hash: txh }); const L = rc.logs.filter((l) => l.address.toLowerCase() === EP.toLowerCase() && l.topics[0].startsWith('0x49628fd1') && l.topics[1]?.toLowerCase() === uoh.toLowerCase()); if (!L.length) return null; return parseInt(L[0].data.slice(2 + 64, 2 + 128), 16) === 1; };
  { const v = await evOk(r1.receipt.transactionHash, h1); rec('zincirdeki UserOperationEvent.success (bağımsız doğrulama)', v === true, 'event.success=' + v + ' bundler.success=' + r1.success); }
  const gained = (await pub.getBalance({ address: dest1 })) - dest1Before;
  rec('hedefe ETH ulaştı (0.01)', gained === parseEther('0.01'), `artış=${gained} wei`);
  const n1 = await nonceOf(A1.addr);
  rec('hesap nonce artışı (0 -> 1)', n1 === 1n, `nonce=${n1}`);

  // (f) UserOp#2
  const op2 = baseOp(A1, 1n, dest1, parseEther('0.02')); const h2 = await signOp(op2, o1);
  const s2 = await bundlerRpc('eth_sendUserOperation', [wire(op2), EP]);
  const r2 = await waitReceipt(h2);
  const n2 = await nonceOf(A1.addr);
  rec('UserOp#2 (nonce 1) dahil edildi', !!s2.result && !!r2 && r2.success === true && n2 === 2n, `send=${JSON.stringify(s2)} tx=${r2?.receipt?.transactionHash} nonce=${n2}`);

  // (g) bozuk imza
  const O2 = mk(K[3]); const A2 = await makeAccount(O2); await fund(A2.addr, '1');
  const bad = baseOp(A2, 0n, dest1, parseEther('0.01')); const badWrong = mk(K[2]); await signOp(bad, badWrong);
  const sb = await bundlerRpc('eth_sendUserOperation', [wire(bad), EP]);
  const code = sb.error?.code;
  rec('bozuk imzalı UserOp reddedildi (-32507 veya -32500)', code === -32507 || code === -32500, JSON.stringify(sb));
  await sleep(4000);
  rec('reddedilen işlem zincire girmedi (hesap2 henüz dağıtılmadı)', (await pub.getCode({ address: A2.addr })) === undefined, '');

  // (h) eşzamanlı iki işlem -> tek paket (iki ayrı hesap)
  const O3 = mk(K[4]); const A3 = await makeAccount(O3); await fund(A3.addr, '1');
  const destC = getAddress('0x000000000000000000000000000000000000bEEF');
  const cA = baseOp(A2, 0n, destC, parseEther('0.01')); const cB = baseOp(A3, 0n, destC, parseEther('0.01'));
  const hA = await signOp(cA, O2), hB = await signOp(cB, O3);
  const [sA, sB] = await Promise.all([bundlerRpc('eth_sendUserOperation', [wire(cA), EP]), bundlerRpc('eth_sendUserOperation', [wire(cB), EP])]);
  const [rA, rB] = await Promise.all([waitReceipt(hA), waitReceipt(hB)]);
  const sameTx = rA && rB && rA.receipt.transactionHash === rB.receipt.transactionHash;
  rec('iki eşzamanlı UserOp tek handleOps işleminde', !!(sameTx && rA.success && rB.success), `A=${JSON.stringify(sA)} B=${JSON.stringify(sB)} txA=${rA?.receipt?.transactionHash} txB=${rB?.receipt?.transactionHash}`);
  const bal = await pub.getBalance({ address: destC });
  rec('eşzamanlı işlemlerin ETH transferi (0.02)', bal === parseEther('0.02'), `bakiye=${bal}`);
  // (i) iç çağrı revert: hesapta ETH yok (yalnızca EntryPoint deposu) -> success:false beklenir
  const O4 = o1; const A4 = await makeAccount(O4, 7n);
  await pub.waitForTransactionReceipt({ hash: await b.w.writeContract({ address: EP, abi: epA.abi, functionName: 'depositTo', args: [A4.addr], value: parseEther('1') }) });
  const destR = getAddress('0x000000000000000000000000000000000000cAfE');
  const rv = baseOp(A4, 0n, destR, parseEther('0.01')); const hR = await signOp(rv, O4);
  const sR = await bundlerRpc('eth_sendUserOperation', [wire(rv), EP]);
  const rR = await waitReceipt(hR);
  const evR = rR ? await evOk(rR.receipt.transactionHash, hR) : null;
  rec('iç çağrısı revert eden op: receipt success=false (zincirdeki event.success=false ile uyumlu)', !!sR.result && !!rR && rR.success === false && evR === false, `send=${JSON.stringify(sR)} bundler.success=${rR?.success} event.success=${evR} hedef bakiye=${await pub.getBalance({ address: destR })}`);
  writeReport();
}

main().catch((e) => { rec('E2E beklenmeyen hata', false, String(e?.stack || e).slice(0, 800)); writeReport(); process.exitCode = 1; }).finally(() => { cleanup(); if (steps.some((s) => !s.ok)) process.exitCode = 1; });
