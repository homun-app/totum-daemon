// Le prove Vitest dell'applicazione desktop girano in UTC, qualunque sia il
// fuso della macchina: le attese con le ore sono in UTC. L'applicazione, nel
// prodotto, continua a mostrare l'ora locale del computer.
//
// Il `globalSetup` corre nel processo principale di Vitest, prima che nasca un
// worker: i worker ereditano l'ambiente del processo, e Node fa rileggere `TZ`
// a V8 e a ICU quando la variabile viene assegnata, su macOS, Linux e Windows.
//
// È JavaScript perché il progetto non ha `@types/node`: `process` non è
// dichiarato per il controllo dei tipi, come per `make-icons.mjs`.

export default function setup() {
  process.env.TZ = "UTC";
}
