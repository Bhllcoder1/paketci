// Bağımsız referans: viem'i yalnızca hesap makinesi olarak kullanır.
// Kullanım: node tools/viem_vectors.mjs > tests/vectors/abi_vectors.json
import { createRequire } from "node:module";
const require = createRequire(new URL("../e2e/node_modules/viem/package.json", import.meta.url));
const { keccak256, encodeAbiParameters, encodeFunctionData, encodeErrorResult, encodeEventTopics, parseAbi, toHex } = require("viem");

const A = (n) => "0x" + n.toString(16).padStart(40, "0");
const hexOf = (len, seed) => "0x" + Array.from({ length: len }, (_, i) => ((i * 31 + seed) & 0xff).toString(16).padStart(2, "0")).join("");

const abi = parseAbi([
  "struct UserOperation { address sender; uint256 nonce; bytes initCode; bytes callData; uint256 callGasLimit; uint256 verificationGasLimit; uint256 preVerificationGas; uint256 maxFeePerGas; uint256 maxPriorityFeePerGas; bytes paymasterAndData; bytes signature; }",
  "function handleOps(UserOperation[] ops, address beneficiary)",
  "function simulateValidation(UserOperation userOp)",
  "function getNonce(address sender, uint192 key) view returns (uint256)",
]);
const errAbi = parseAbi([
  "struct ReturnInfo { uint256 preOpGas; uint256 prefund; bool sigFailed; uint48 validAfter; uint48 validUntil; bytes paymasterContext; }",
  "struct StakeInfo { uint256 stake; uint256 unstakeDelaySec; }",
  "struct AggregatorStakeInfo { address aggregator; StakeInfo stakeInfo; }",
  "error FailedOp(uint256 opIndex, string reason)",
  "error ValidationResult(ReturnInfo returnInfo, StakeInfo senderInfo, StakeInfo factoryInfo, StakeInfo paymasterInfo)",
  "error ValidationResultWithAggregation(ReturnInfo returnInfo, StakeInfo senderInfo, StakeInfo factoryInfo, StakeInfo paymasterInfo, AggregatorStakeInfo aggregatorInfo)",
  "error SignatureValidationFailed(address aggregator)",
  "error Error(string message)",
]);

const base = {
  sender: A(0x1111111111111111111111111111111111111111n),
  nonce: 0n, initCode: "0x", callData: "0x",
  callGasLimit: 100000n, verificationGasLimit: 150000n, preVerificationGas: 21000n,
  maxFeePerGas: 2000000000n, maxPriorityFeePerGas: 1000000000n,
  paymasterAndData: "0x", signature: "0x",
};
const EP = A(0x5ff137d4b0fdcd49dca30c7cf57e578a026d2789n);
const MAXU256 = (1n << 256n) - 1n;
const cases = [
  { name: "bos_alanlar", op: { ...base }, ep: EP, chainId: 1 },
  { name: "dolu_initCode", op: { ...base, initCode: hexOf(60, 1), signature: hexOf(65, 2), callData: "0xb61d27f6" }, ep: EP, chainId: 1 },
  { name: "paymaster_dolu", op: { ...base, paymasterAndData: hexOf(20 + 64 + 65, 3), signature: hexOf(65, 4), callData: hexOf(36, 5) }, ep: EP, chainId: 137 },
  { name: "buyuk_calldata", op: { ...base, callData: hexOf(5000, 6), signature: hexOf(65, 7) }, ep: EP, chainId: 8453 },
  { name: "nonce_192bit_anahtar", op: { ...base, nonce: (0xabcdefn << 168n) | 7n, signature: hexOf(65, 8) }, ep: EP, chainId: 10 },
  { name: "nonce_max_anahtar", op: { ...base, nonce: (((1n << 192n) - 1n) << 64n) | 0xffffffffffffffffn }, ep: EP, chainId: 1 },
  { name: "chainId_buyuk", op: { ...base, nonce: 3n, callData: hexOf(100, 9) }, ep: EP, chainId: 11155111 },
  { name: "chainId_cok_buyuk", op: { ...base, nonce: 1n }, ep: EP, chainId: 18446744073709551615n },
  { name: "baska_entrypoint", op: { ...base, callData: hexOf(68, 10), signature: hexOf(65, 11) }, ep: A(0xdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefn), chainId: 42161 },
  { name: "max_gas_degerleri", op: { ...base, callGasLimit: MAXU256, verificationGasLimit: MAXU256, preVerificationGas: MAXU256, maxFeePerGas: MAXU256, maxPriorityFeePerGas: MAXU256, nonce: MAXU256 }, ep: EP, chainId: 1 },
  { name: "sifir_gas", op: { ...base, callGasLimit: 0n, verificationGasLimit: 0n, preVerificationGas: 0n, maxFeePerGas: 0n, maxPriorityFeePerGas: 0n }, ep: EP, chainId: 31337 },
  { name: "tek_bayt_alanlar", op: { ...base, initCode: "0x01", callData: "0x02", paymasterAndData: "0x03", signature: "0x04" }, ep: EP, chainId: 5 },
  { name: "32_bayt_sinir", op: { ...base, initCode: hexOf(32, 12), callData: hexOf(33, 13), paymasterAndData: hexOf(31, 14), signature: hexOf(64, 15) }, ep: EP, chainId: 56 },
  { name: "sifir_adres_sender", op: { ...base, sender: A(0n), nonce: 42n }, ep: EP, chainId: 1 },
];

const packTypes = [
  { type: "address" }, { type: "uint256" }, { type: "bytes32" }, { type: "bytes32" },
  { type: "uint256" }, { type: "uint256" }, { type: "uint256" }, { type: "uint256" }, { type: "uint256" }, { type: "bytes32" },
];
const s = (v) => (typeof v === "bigint" ? v.toString() : v);
const opJson = (o) => Object.fromEntries(Object.entries(o).map(([k, v]) => [k, s(v)]));

const userOps = cases.map((c) => {
  const o = c.op;
  const packed = encodeAbiParameters(packTypes, [o.sender, o.nonce, keccak256(o.initCode), keccak256(o.callData), o.callGasLimit, o.verificationGasLimit, o.preVerificationGas, o.maxFeePerGas, o.maxPriorityFeePerGas, keccak256(o.paymasterAndData)]);
  const hash = keccak256(encodeAbiParameters([{ type: "bytes32" }, { type: "address" }, { type: "uint256" }], [keccak256(packed), c.ep, BigInt(c.chainId)]));
  return {
    name: c.name, op: opJson(o), entryPoint: c.ep, chainId: String(c.chainId), userOpHash: hash,
    simulateValidation: encodeFunctionData({ abi, functionName: "simulateValidation", args: [o] }),
  };
});
const beneficiary = A(0xbeefn);
const handleOps = [
  { name: "bos_liste", ops: [], beneficiary },
  { name: "tek_op", ops: [0], beneficiary },
  { name: "uc_op", ops: [1, 2, 3], beneficiary },
  { name: "hepsi", ops: cases.map((_, i) => i), beneficiary },
].map((h) => ({ ...h, calldata: encodeFunctionData({ abi, functionName: "handleOps", args: [h.ops.map((i) => cases[i].op), h.beneficiary] }) }));

const getNonce = [
  { sender: base.sender, key: 0n }, { sender: base.sender, key: 1n },
  { sender: A(0xabcn), key: (1n << 192n) - 1n }, { sender: A(0n), key: 0x1234567890abcdefn << 100n },
].map((g) => ({ sender: g.sender, key: g.key.toString(), calldata: encodeFunctionData({ abi, functionName: "getNonce", args: [g.sender, g.key] }) }));

const ret = (preOpGas, prefund, sigFailed, validAfter, validUntil, ctx) => ({ preOpGas, prefund, sigFailed, validAfter, validUntil, paymasterContext: ctx });
const si = (a, b) => ({ stake: a, unstakeDelaySec: b });
const vrArgs = (r) => [r, si(1n, 2n), si(3n, 4n), si(10n ** 18n, 86400n)];
const vr = [
  { name: "gecerli_suresiz", r: ret(55000n, 123456789n, false, 0, 0, "0x") },
  { name: "imza_hatali", r: ret(1n, 2n, true, 0, 0, "0x") },
  { name: "zaman_araligi", r: ret(70000n, 10n ** 16n, false, 1700000000, 1800000000, hexOf(40, 16)) },
  { name: "uint48_max", r: ret(0n, 0n, false, 281474976710655, 281474976710655, "0x") },
].map((x) => ({
  name: x.name,
  expected: { preOpGas: x.r.preOpGas.toString(), prefund: x.r.prefund.toString(), sigFailed: x.r.sigFailed, validAfter: x.r.validAfter, validUntil: x.r.validUntil },
  data: encodeErrorResult({ abi: errAbi, errorName: "ValidationResult", args: vrArgs(x.r) }),
}));

const agg = A(0xa66n);
const reverts = {
  validationResult: vr,
  failedOp: [
    { opIndex: 0, reason: "AA23 reverted: foo" },
    { opIndex: 7, reason: "" },
    { opIndex: 2, reason: "AA33 reverted (or OOG) ".repeat(6) },
  ].map((f) => ({ ...f, data: encodeErrorResult({ abi: errAbi, errorName: "FailedOp", args: [BigInt(f.opIndex), f.reason] }) })),
  errorString: ["execution reverted", "", "x".repeat(100)].map((m) => ({ message: m, data: encodeErrorResult({ abi: errAbi, errorName: "Error", args: [m] }) })),
  signatureValidationFailed: { aggregator: agg, data: encodeErrorResult({ abi: errAbi, errorName: "SignatureValidationFailed", args: [agg] }) },
  validationResultWithAggregation: { aggregator: agg, data: encodeErrorResult({ abi: errAbi, errorName: "ValidationResultWithAggregation", args: [...vrArgs(ret(1n, 2n, false, 0, 0, "0x")), { aggregator: agg, stakeInfo: si(5n, 6n) }] }) },
};

// UserOperationEvent günlük vektörleri (viem ile kodlanmış topics + data).
const evAbi = parseAbi([
  "event UserOperationEvent(bytes32 indexed userOpHash, address indexed sender, address indexed paymaster, uint256 nonce, bool success, uint256 actualGasCost, uint256 actualGasUsed)",
  "event BeforeExecution()",
]);
const evCase = (name, hash, sender, paymaster, nonce, success, cost, used) => ({
  name, userOpHash: hash, sender, paymaster, nonce: nonce.toString(), success, actualGasCost: cost.toString(), actualGasUsed: used.toString(),
  topics: encodeEventTopics({ abi: evAbi, eventName: "UserOperationEvent", args: { userOpHash: hash, sender, paymaster } }),
  data: encodeAbiParameters([{ type: "uint256" }, { type: "bool" }, { type: "uint256" }, { type: "uint256" }], [nonce, success, cost, used]),
});
const userOpEvents = {
  entryPoint: EP,
  beforeExecutionTopics: encodeEventTopics({ abi: evAbi, eventName: "BeforeExecution" }),
  cases: [
    evCase("basarili_paymastersiz", keccak256("0x01"), A(0x1111n), A(0n), 0n, true, 123456789012345n, 98765n),
    evCase("basarisiz_paymasterli", keccak256("0x02"), A(0x2222n), A(0x9a9an), (0xabcn << 64n) | 5n, false, 1n, 21000n),
    evCase("max_degerler", keccak256("0x03"), A(0x3333n), A(0xdeadn), MAXU256, true, MAXU256, MAXU256),
  ],
};

console.log(JSON.stringify({ userOps, handleOps, getNonce, reverts, userOpEvents }, null, 1));
