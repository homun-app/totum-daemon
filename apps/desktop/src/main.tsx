// La finestra popover: il contenitore che collega il componente
// presentazionale allo stato del daemon, alle preferenze dell'applicazione,
// agli aggiornamenti (DA7d) e ai comandi del processo Rust.
//
// La finestra è trasparente (AD-069): il corpo del documento lo dice con
// `data-window`, così il foglio di stile non gli dà un fondo — fuori dalla
// scheda del popover si vede il desktop — dove le altre finestre lo hanno.

import App from "./App";
import { mount } from "./mount";

document.body.dataset.window = "popover";

void mount(<App />);
