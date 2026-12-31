#!/usr/bin/env node
// 版本清单签名工具：keygen / notes / manifest / sign / verify / check / self-test。
// 仅用 Node 内置 crypto（Ed25519），无额外依赖。
//   keygen  --out-dir <dir> [--name prod]
//   notes   --version <ver> --changelog <md> --out <notes.md>
//   manifest --version <ver> --notes-file <md|txt> --asset-file <exe> --asset-url <https url> --out <latest.json> [--asset-name <name>]
//   sign    --manifest <in> --manifest-out <out> [--key <pem-file>]   (默认读环境变量 MANIFEST_SIGNING_KEY)
//   verify  --manifest <in> --sig <sig-file> [--pubkey <hex>]        (默认从 src-tauri/src/update.rs 读取公钥)
//   check   --manifest <in> --version <ver> --repo <owner/repo> --tag <vX.Y.Z>
//   self-test
import {
  createHash,
  createPrivateKey,
  createPublicKey,
  generateKeyPairSync,
  sign as cryptoSign,
  verify as cryptoVerify,
} from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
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

export function publicKeyHexFromDer(der) {
  return Buffer.from(der).subarray(-32).toString("hex");
}

export function extractChangelogSection(text, version) {
  const lines = text.split(/\r?\n/);
  const header = `## [${version}]`;
  const start = lines.findIndex((line) => {
    const trimmed = line.trimEnd();
    return trimmed === header || trimmed.startsWith(header + " ") || trimmed.startsWith(header + "\t");
  });
  if (start < 0) throw new Error(`CHANGELOG 中找不到版本 ${version} 的章节`);
  let end = start + 1;
  while (end < lines.length && !/^##\s*\[/.test(lines[end])) end++;
  return lines.slice(start + 1, end).join("\n").trim();
}

export function resolveNotes(notesFile, version) {
  const raw = readFileSync(notesFile, "utf8");
  if (/^##\s*\[/m.test(raw)) return extractChangelogSection(raw, version);
  const plain = raw.trim();
  if (!plain) throw new Error("notes 为空");
  return plain;
}

export function validateManifest(manifest, expected) {
  if (!manifest || typeof manifest !== "object" || Array.isArray(manifest)) {
    throw new Error("清单必须是 JSON 对象");
  }
  if (manifest.version !== expected.version) {
    throw new Error(`清单 version ${manifest.version} 与期望 ${expected.version} 不一致`);
  }
  if (typeof manifest.notes !== "string" || !manifest.notes.trim()) {
    throw new Error("清单 notes 不能为空");
  }
  if (expected.tag.replace(/^v/, "") !== expected.version) {
    throw new Error(`tag ${expected.tag} 与 version ${expected.version} 不一致`);
  }
  if (!Array.isArray(manifest.assets) || manifest.assets.length === 0) {
    throw new Error("清单 assets 不能为空");
  }
  const setupAssets = manifest.assets.filter(
    (a) => typeof a?.name === "string" && a.name.toLowerCase().endsWith("setup.exe")
  );
  if (setupAssets.length !== 1) {
    throw new Error(`清单必须恰好包含 1 个 setup.exe 资产，实际 ${setupAssets.length}`);
  }
  for (const asset of manifest.assets) {
    const name = asset?.name;
    if (typeof name !== "string" || name.length < 1 || name.length > 128) {
      throw new Error(`清单资产名长度不合法: ${name}`);
    }
    if (/[/\\:\x00-\x1f]/.test(name) || name.includes("..") || name.trim() !== name) {
      throw new Error(`清单资产名不合法: ${name}`);
    }
    const expectedUrl = `https://github.com/${expected.repo}/releases/download/${expected.tag}/${name}`;
    if (asset.url !== expectedUrl) {
      throw new Error(`清单资产 URL 不合法: ${asset.url}，期望 ${expectedUrl}`);
    }
    if (typeof asset.sha256 !== "string" || !/^[0-9a-f]{64}$/.test(asset.sha256)) {
      throw new Error(`清单资产 sha256 不合法: ${asset.sha256}`);
    }
  }
  return setupAssets[0];
}

function loadPublicKeyHex(args) {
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
  return createPublicKey({ key: pubDer, format: "der", type: "spki" });
}

export function verifyManifestSignature(manifestPath, sigPath, pubKey) {
  const sigBuf = Buffer.from(readFileSync(sigPath, "utf8").trim(), "hex");
  if (sigBuf.length !== 64) throw new Error("签名长度必须是 64 字节");
  return cryptoVerify(null, readFileSync(manifestPath), pubKey, sigBuf);
}

const [cmd, ...rest] = process.argv.slice(2);
const args = parseArgs(rest);

if (cmd === "keygen") {
  const dir = args["out-dir"] || ".";
  const name = args.name || "prod";
  mkdirSync(dir, { recursive: true });
  const { privateKey, publicKey } = generateKeyPairSync("ed25519");
  const privPem = privateKey.export({ format: "pem", type: "pkcs8" });
  const pubHex = publicKeyHexFromDer(publicKey.export({ format: "der", type: "spki" }));
  writeFileSync(join(dir, `${name}-private.pem`), privPem);
  writeFileSync(join(dir, `${name}-public.hex`), pubHex + "\n");
  console.log(`wrote ${join(dir, name + "-private.pem")} and ${name}-public.hex`);
  console.log(`公钥：${pubHex}`);
} else if (cmd === "notes") {
  if (!args.version || !args.changelog || !args.out) {
    throw new Error("notes 需要 --version --changelog --out");
  }
  const notes = extractChangelogSection(readFileSync(args.changelog, "utf8"), String(args.version).replace(/^v/, ""));
  writeFileSync(args.out, notes + "\n");
  console.log(`wrote ${args.out} (${notes.length} chars)`);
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
  const version = String(args.version).replace(/^v/, "");
  const asset = readFileSync(args["asset-file"]);
  const sha256 = createHash("sha256").update(asset).digest("hex");
  const name = args["asset-name"] || basename(args["asset-file"]);
  const notes = resolveNotes(args["notes-file"], version);
  const manifest = {
    version,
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
  const pubKey = loadPublicKeyHex(args);
  if (!verifyManifestSignature(args.manifest, args.sig, pubKey)) {
    console.error("签名校验失败");
    process.exit(1);
  }
  console.log("签名校验通过");
} else if (cmd === "check") {
  if (!args.manifest || !args.version || !args.repo || !args.tag) {
    throw new Error("check 需要 --manifest --version --repo --tag");
  }
  const manifest = JSON.parse(readFileSync(args.manifest, "utf8"));
  const setup = validateManifest(manifest, {
    version: String(args.version).replace(/^v/, ""),
    repo: args.repo,
    tag: args.tag,
  });
  console.log(`清单检查通过: version=${manifest.version} assets=${manifest.assets.length} setup=${setup.name}`);
} else if (cmd === "self-test") {
  const dir = mkdtempSync(join(tmpdir(), "release-meta-"));
  try {
    const { privateKey, publicKey } = generateKeyPairSync("ed25519");
    const assetFile = join(dir, "Disk.Sniffer_9.9.9_x64-setup.exe");
    writeFileSync(assetFile, "fixture installer bytes\n");
    const changelogFile = join(dir, "CHANGELOG.md");
    writeFileSync(
      changelogFile,
      "# Changelog\n\n## [Unreleased]\n\n- pending\n\n## [9.9.9] - 2026-01-01\n\n### Added\n\n- fixture note z\n\n## [9.9.8] - 2025-12-01\n\n- old\n"
    );
    const notes = resolveNotes(changelogFile, "9.9.9");
    if (!notes.includes("fixture note") || notes.includes("old")) {
      throw new Error("CHANGELOG 章节提取错误");
    }
    const sha256 = createHash("sha256").update(readFileSync(assetFile)).digest("hex");
    const manifest = {
      version: "9.9.9",
      notes,
      assets: [{ name: basename(assetFile), url: "https://github.com/acme/tool/releases/download/v9.9.9/Disk.Sniffer_9.9.9_x64-setup.exe", sha256 }],
    };
    const manifestFile = join(dir, "latest.json");
    writeFileSync(manifestFile, JSON.stringify(manifest, null, 2) + "\n");
    const sigFile = join(dir, "latest.json.sig");
    writeFileSync(sigFile, cryptoSign(null, readFileSync(manifestFile), privateKey).toString("hex") + "\n");
    if (!verifyManifestSignature(manifestFile, sigFile, publicKey)) throw new Error("签名自检失败");
    validateManifest(manifest, { version: "9.9.9", repo: "acme/tool", tag: "v9.9.9" });
    const badCases = [
      { ...manifest, version: "9.9.8" },
      { ...manifest, assets: [{ ...manifest.assets[0], url: "https://evil.example/x/setup.exe" }] },
      { ...manifest, assets: [{ ...manifest.assets[0], name: "../evil.exe" }] },
      { ...manifest, assets: [{ ...manifest.assets[0], sha256: "not-a-hash" }] },
    ];
    for (const bad of badCases) {
      let failed = false;
      try {
        validateManifest(bad, { version: "9.9.9", repo: "acme/tool", tag: "v9.9.9" });
      } catch {
        failed = true;
      }
      if (!failed) throw new Error("清单校验未拒绝非法用例");
    }
    const original = readFileSync(manifestFile);
    writeFileSync(manifestFile, Buffer.concat([original, Buffer.from(" ")]));
    if (verifyManifestSignature(manifestFile, sigFile, publicKey)) throw new Error("篡改清单仍通过验签");
    console.log("release-meta self-test passed");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
} else {
  console.error("用法：release-meta.mjs <keygen|notes|manifest|sign|verify|check|self-test> [options]");
  process.exit(2);
}
