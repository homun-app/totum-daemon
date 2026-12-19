// La verifica delle firme dell'updater (DA7b), nel formato di minisign che il
// processo dell'applicazione verificherà con `minisign-verify` quando
// aggiorna: la chiave pubblica — `plugins.updater.pubkey`, cioè il file `.pub`
// di `tauri signer generate` — e una firma — il file `.sig` di `tauri signer
// sign`, lo stesso testo che va nel manifest di un canale. Qui si controlla
// ciò che l'applicazione installata controllerà, ma prima: con la chiave
// pubblica del repository, sulla chiave segreta prima di costruire e sui
// pacchetti appena costruiti, prima che vadano in una release. Ed25519 e
// BLAKE2b sono nella libreria di Node: nessuna dipendenza.
//
// Il formato (jedisct1.github.io/minisign): chiave e firma sono testi di
// righe, la prima «untrusted comment: …»; la CLI di Tauri li scrive in base64
// e così li legge il plugin. Una firma porta un commento fidato — ciò che
// `tauri signer sign --app-version` scrive come `timestamp:…\tfile:…\tversion:…`
// — coperto da una seconda firma, così la versione annunciata dal manifest è
// legata al pacchetto firmato.

import { createHash, createPublicKey, verify as verifyEd25519 } from "node:crypto";

import { Failure } from "./cli.mjs";

// Il prefisso delle righe di commento, come minisign le pretende.
const UNTRUSTED = "untrusted comment: ";
const TRUSTED = "trusted comment: ";

// Decodifica base64 standard, con la rigidità del plugin: alfabeto, lunghezza
// multipla di quattro e codifica canonica. Un testo che non lo è è un errore
// esplicito, mai una lettura permissiva.
export function decodeBase64(text, what) {
  if (typeof text !== "string" || !/^[A-Za-z0-9+/]+={0,2}$/.test(text) || text.length % 4 !== 0) {
    throw new Failure(`${what} non è base64`);
  }
  const bytes = Buffer.from(text, "base64");
  if (bytes.toString("base64") !== text) throw new Failure(`${what} non è base64`);
  return bytes;
}

// Le righe di un testo minisign: senza la riga vuota finale, se c'è.
const linesOf = (text) =>
  text.split("\n").filter((line, index, all) => !(index === all.length - 1 && line === ""));

// Il testo di byte decodificati, se è UTF-8 valido: come il plugin, che rifiuta
// un testo che non lo è.
function textOf(bytes, what) {
  const text = bytes.toString("utf8");
  if (!Buffer.from(text, "utf8").equals(bytes)) throw new Failure(`${what} non è testo UTF-8`);
  return text;
}

// Una chiave Ed25519 da 32 byte, come la verifica la libreria di Node.
function ed25519(bytes) {
  return createPublicKey({
    key: { kty: "OKP", crv: "Ed25519", x: bytes.toString("base64url") },
    format: "jwk",
  });
}

// I 42 byte di una chiave pubblica: `Ed` — l'algoritmo, l'unico che la CLI di
// Tauri genera —, 8 byte di identificatore e i 32 della chiave. Più lunga o
// con un altro algoritmo non è una chiave di Tauri.
export function parsePublicKey(publicKey) {
  const what = "la chiave pubblica dell'updater";
  const text = textOf(decodeBase64(publicKey, what), what);
  const lines = linesOf(text);
  if (lines.length !== 2 || !lines[0].startsWith(UNTRUSTED)) {
    throw new Failure(`${what} non è una chiave minisign (due righe, la prima un commento)`);
  }
  const bytes = decodeBase64(lines[1], what);
  if (bytes.length !== 42 || bytes.subarray(0, 2).toString("latin1") !== "Ed") {
    throw new Failure(`${what} non è una chiave Ed25519 di minisign (42 byte, algoritmo Ed)`);
  }
  return { algorithm: "Ed", keyId: Buffer.from(bytes.subarray(2, 10)), key: ed25519(bytes.subarray(10)) };
}

// Una firma: l'algoritmo — `ED`, Ed25519 sul BLAKE2b del file, che è come firma
// la CLI di Tauri, oppure `Ed`, Ed25519 sul file letto per intero —,
// l'identificatore della chiave, i 64 byte della firma, il commento fidato e
// la firma globale che lo copre.
export function parseSignature(signature) {
  const text = textOf(decodeBase64(signature, "la firma"), "la firma");
  const lines = linesOf(text);
  if (lines.length !== 4 || !lines[0].startsWith(UNTRUSTED) || !lines[2].startsWith(TRUSTED)) {
    throw new Failure(
      "la firma non è una firma minisign (quattro righe: commento, firma, commento fidato, firma)",
    );
  }
  const bytes = decodeBase64(lines[1], "la firma");
  const algorithm = bytes.subarray(0, 2).toString("latin1");
  if (bytes.length !== 74 || (algorithm !== "ED" && algorithm !== "Ed")) {
    throw new Failure("la firma non è una firma Ed25519 di minisign (74 byte, algoritmo ED oppure Ed)");
  }
  const globalSignature = decodeBase64(lines[3], "la firma globale della firma");
  if (globalSignature.length !== 64) throw new Failure("la firma globale della firma non è di 64 byte");
  const trustedComment = lines[2].slice(TRUSTED.length);
  return {
    algorithm,
    keyId: Buffer.from(bytes.subarray(2, 10)),
    signature: Buffer.from(bytes.subarray(10)),
    trustedComment,
    globalSignature,
  };
}

// La versione che la firma dichiara, dal commento fidato, oppure `null` quando
// non ne dichiara una: la firma di `tauri signer sign` senza `--app-version`.
export function signedVersion(signature) {
  const field = signature.trustedComment.split("\t").find((each) => each.startsWith("version:"));
  return field === undefined ? null : field.slice("version:".length);
}

// Verifica una firma su un file con una chiave pubblica, come farà il plugin:
// l'identificatore della chiave, la firma globale del commento fidato e la
// firma del file. `publicKey` è il testo di `plugins.updater.pubkey` oppure
// quella già letta da `parsePublicKey`. Un'informazione che non torna è un
// `Failure` che dice quale. Restituisce il commento fidato e la versione che
// dichiara.
export function verify(data, signatureText, publicKey) {
  const key = typeof publicKey === "string" ? parsePublicKey(publicKey) : publicKey;
  const signature = parseSignature(signatureText);
  if (!key.keyId.equals(signature.keyId)) {
    throw new Failure("la firma è di un'altra chiave: non è quella pubblica in plugins.updater.pubkey");
  }
  // Il commento fidato si può leggere soltanto dopo averne verificato la firma.
  const covered = Buffer.concat([signature.signature, Buffer.from(signature.trustedComment, "utf8")]);
  if (!verifyEd25519(null, covered, key.key, signature.globalSignature)) {
    throw new Failure("il commento fidato della firma non verifica: la firma è stata alterata");
  }
  // La firma globale copre i byte della firma: quella del file copre il file,
  // o il suo BLAKE2b quando l'algoritmo è `ED`.
  const message = signature.algorithm === "ED" ? createHash("blake2b512").update(data).digest() : data;
  if (!verifyEd25519(null, message, key.key, signature.signature)) {
    throw new Failure("la firma non corrisponde a questo file");
  }
  return { trustedComment: signature.trustedComment, version: signedVersion(signature) };
}
