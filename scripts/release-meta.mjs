#!/usr/bin/env node
// 版本清单签名工具：keygen / manifest / sign / verify。
// 仅用 Node 内置 crypto（Ed25519），无额外依赖。
//   keygen  --out-dir <dir> [--name prod]
//   manifest --version <ver> --notes-file <md|txt> --asset-file <exe> --asset-url <https url> --out <latest.json>
//   sign    --manifest <in> --manifest-out <out> [--key <pem-file>]   (默认读环境变量 MANIFEST_SIGNING_KEY)
//   verify  --manifest <in> --sig <sig-file> [--pubkey <hex>]        (默认从 src-tauri/src/update.rs 读取公钥)
import {
  createHash,
  createPrivateKey,
  createPublicKey,
  generateKeyPairSync,
  sign as cryptoSign,
  verify as cryptoVerify,
} from "node:crypto";
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (!a.startsWith("--")) continue;
    const key = a.slice(2);
    const next = argv[i + 1];
    if (next === undefined || next.startsWith("--")) out[key] = true;
    else {
      out[key] = next;
      i++;
    }
  }
  return out;
}

function loadPrivateKey(args) {
  let pem = args.key ? readFileSync(args.key, "utf8") : process.env.MANIFEST_SIGNING_KEY;
  if (!pem) throw new Error("缺少签名私钥：提供 --key 或设置环境变量 MANIFEST_SIGNING_KEY");
  pem = pem.replace(/\\n/g, "\n").trim();
  const key = createPrivateKey(pem);
  if (key.asymmetricKeyType !== "ed25519") throw new Error("私钥必须是 Ed25519");
  return key;
}

const [cmd, ...rest] = process.argv.slice(2);
const args = parseArgs(rest);

if (cmd === "keygen") {
  const dir = args["out-dir"] || ".";
  const name = args.name || "prod";
  mkdirSync(dir, { recursive: true });
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  const privPem = privateKey.export({ format: "pem", type: "pkcs8" });
  const pubHex = Buffer.from(publicKey.export({ format: "der", type: "spki" }))
    .subarray(-32)
    .toString("hex");
  writeFileSync(join(dir, `${name}-private.pem`), privPem);
  writeFileSync(join(dir, `${name}-public.hex`), pubHex + "\n");
  console.log(`wrote ${join(dir, name + "-private.pem")} and ${name}-public.hex`);
  console.log(`公钥：${pubHex}`);
} else if (cmd === "manifest") {
  if (
    !args.version ||
    !args["notes-file"] ||
    !args["asset-file"] ||
    !args["asset-url"] ||
    !args.out
  ) {
    throw new Error("manifest 需要 --version --notes-file --asset-file --asset-url --out");
  }
  const asset = readFileSync(args["asset-file"]);
  const sha256 = createHash("sha256").update(asset).digest("hex");
  const name = args["asset-name"] || basename(args["asset-file"]);
  const notes = readFileSync(args["notes-file"], "utf8").trim();
  const manifest = {
    version: String(args.version).replace(/^v/, ""),
    notes,
    assets: [{ name, url: args["asset-url"], sha256 }],
  };
  writeFileSync(args.out, JSON.stringify(manifest, null, 2) + "\n");
  console.log(`wrote ${args.out} (sha256 ${sha256})`);
} else if (cmd === "sign") {
  if (!args.manifest || !args["manifest-out"]) {
    throw new Error("sign 需要 --manifest 与 --manifest-out");
  }
  const key = loadPrivateKey(args);
  const data = readFileSync(args.manifest);
  const sig = cryptoSign(null, data, key).toString("hex");
  writeFileSync(args["manifest-out"], sig + "\n");
  console.log(`wrote ${args["manifest-out"]}`);
} else if (cmd === "verify") {
  if (!args.manifest || !args.sig) throw new Error("verify 需要 --manifest 与 --sig");
  let pubHex = args.pubkey;
  if (!pubHex) {
    const updateRs = readFileSync(
      fileURLToPath(new URL("../src-tauri/src/update.rs", import.meta.url)),
      "utf8"
    );
    const m = updateRs.match(/MANIFEST_PUBLIC_KEY_HEX: &str =\s*"([0-9a-fA-F]{64})"/);
    if (!m) throw new Error("无法从 update.rs 读取 MANIFEST_PUBLIC_KEY_HEX");
    pubHex = m[1];
  }
  if (!/^[0-9a-fA-F]{64}$/.test(pubHex)) throw new Error("公钥必须是 64 位十六进制");
  const pubDer = Buffer.concat([
    Buffer.from("302a300506032b6570032100", "hex"),
    Buffer.from(pubHex, "hex"),
  ]);
  const pubKey = createPublicKey({ key: pubDer, format: "der", type: "spki" });
  const sigBuf = Buffer.from(readFileSync(args.sig, "utf8").trim(), "hex");
  if (sigBuf.length !== 64) throw new Error("签名长度必须是 64 字节");
  const ok = cryptoVerify(null, readFileSync(args.manifest), pubKey, sigBuf);
  if (!ok) {
    console.error("签名校验失败");
    process.exit(1);
  }
  console.log("签名校验通过");
} else {
  console.error("用法：release-meta.mjs <keygen|manifest|sign|verify> [options]");
  process.exit(2);
}
