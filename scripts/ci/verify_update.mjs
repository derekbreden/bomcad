// Check the detached signature and its authenticated version with the key built into Bomcad.
import assert from "node:assert/strict";
import { createHash, createPublicKey, verify } from "node:crypto";
import { readFileSync } from "node:fs";
import { basename } from "node:path";

const [, , file, announced] = process.argv;
assert.match(announced, /^\d+\.\d+\.\d+$/);
const config = JSON.parse(readFileSync(new URL("../../desktop/tauri/src-tauri/tauri.conf.json", import.meta.url)));
const decode = (value) => Buffer.from(value, "base64");
const lines = (value) => decode(value).toString().trim().split(/\r?\n/);
const key = decode(lines(config.plugins.updater.pubkey)[1]);
const [, raw, comment, global] = lines(readFileSync(file + ".sig", "utf8"));
const signature = decode(raw);
assert.equal(signature.subarray(0, 2).toString(), "ED");
assert.deepEqual(signature.subarray(2, 10), key.subarray(2, 10));
const publicKey = createPublicKey({format: "jwk", key: {
  kty: "OKP", crv: "Ed25519", x: key.subarray(10).toString("base64url"),
}});
const proof = signature.subarray(10);
const digest = createHash("blake2b512").update(readFileSync(file)).digest();
assert(verify(null, digest, publicKey, proof), "Invalid package signature");
assert.match(comment, /^trusted comment: /);
const trusted = comment.slice("trusted comment: ".length);
assert(verify(null, Buffer.concat([proof, Buffer.from(trusted)]), publicKey, decode(global)), "Invalid signed metadata");
assert(trusted.split("\t").includes("version:" + announced), "Wrong release version");
console.log("Verified", basename(file), announced);
