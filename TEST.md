# Primo test con le AirPods

Guida per il primo collaudo di linpods (M1) con AirPods vere. Ogni passo dice cosa aspettarsi; se un passo fallisce,
fermati e guarda "Se non funziona" in fondo. Tempo stimato: 20-30 minuti.

I comandi partono dalla radice del repo (`~/git/linpods`). Per tenere i temporanei fuori da `/tmp`:

```bash
export TMPDIR=$HOME/.cache/tmp CARGO_TARGET_DIR=$PWD/target/app
mkdir -p $TMPDIR
```

## 1. Prerequisiti

- AirPods abbinate e connesse nelle impostazioni Bluetooth di KDE (devono suonare musica in A2DP).
- Il microfono stereo (flusso AAP 0x58) esiste solo sui modelli con chip H2: AirPods Pro 2 e 3, AirPods 4 e 5,
  AirPods Max 2. Sugli altri modelli stato e noise control funzionano, il microfono no.
- Pacchetti: BlueZ, PipeWire con WirePlumber 0.5, GStreamer con `gstreamer1-plugin-libav` (decoder `avdec_aac`) e
  il plugin `pipewiresink`, WebKitGTK 4.1, Node per la UI.
- Controllo rapido del decoder, senza AirPods:

  ```bash
  cargo run -q -p linpods-mic --bin mic-probe -- check-decoder     # atteso: "decoder ok"
  cargo run -q -p linpods-mic --bin mic-probe -- tone 5            # una sorgente "linpods test tone" per 5 s
  ```

## 2. WirePlumber senza Hands-Free

Con HFP/HSP attivi, appena un'app registra dalle AirPods WirePlumber passa al profilo Hands-Free e l'audio diventa
mono. Il file `contrib/wireplumber/51-linpods.conf` toglie i ruoli HFP/HSP e lo switch automatico.

```bash
mkdir -p ~/.config/wireplumber/wireplumber.conf.d
cp contrib/wireplumber/51-linpods.conf ~/.config/wireplumber/wireplumber.conf.d/
systemctl --user restart wireplumber
```

Dopo il riavvio spegni e riaccendi le AirPods (o riconnettile) e verifica:

```bash
wpctl settings bluetooth.autoswitch-to-headset-profile   # atteso: false
wpctl status                                             # le AirPods compaiono come sink, profilo A2DP
pactl list cards | grep -iA3 'profiles:'                 # nessun profilo headset-head-unit
```

Se `wpctl settings` dice ancora `true`, un valore salvato in passato ha la precedenza:
`wpctl settings --save bluetooth.autoswitch-to-headset-profile false`.

Per tornare indietro: `rm ~/.config/wireplumber/wireplumber.conf.d/51-linpods.conf` e di nuovo
`systemctl --user restart wireplumber`.

## 3. aap-probe: trovare le AirPods

```bash
cargo build -q -p linpods-core --bin aap-probe
target/app/debug/aap-probe list
```

Atteso: una riga `AA:BB:CC:DD:EE:FF  <nome delle AirPods>`. Con `no AirPods connected` le AirPods non sono connesse
in BlueZ, oppure BlueZ non le riconosce (né UUID AAP, né product ID Apple in tabella): annota l'output di
`bluetoothctl info <indirizzo>`.

Usa l'indirizzo trovato nei passi seguenti (qui `$ADDR`):

```bash
ADDR=AA:BB:CC:DD:EE:FF
```

## 4. aap-probe watch: stato

```bash
target/app/debug/aap-probe watch $ADDR
```

Atteso, nel giro di qualche secondo, una serie di righe `DeviceState { ... }`:

- la prima con `ready: true` (handshake riuscito) e `model_name` dal product ID;
- poi `battery` con `left`/`right`/`case` e le percentuali, `left_ear`/`right_ear` (`InEar`, `OutOfEar`, `InCase`);
- `noise_control` (`Off`, `NoiseCancellation`, `Transparency`, `Adaptive`) e le impostazioni (`mic_side`,
  `conversation_awareness`, ...);
- `initial_report_done: true` circa 1 s dopo il primo report delle impostazioni.

Prova: togli una cuffietta dall'orecchio (cambia `left_ear` o `right_ear`), cambia modalità con lo stelo (cambia
`noise_control`). Esci con Ctrl+C. Annota se `initial_report_done` non diventa mai `true`: dopo 60 s senza report la
sessione si chiude con "no settings report within 60 s".

## 5. aap-probe mic: registrare il flusso grezzo

Parla nelle AirPods per 10 secondi mentre gira:

```bash
target/app/debug/aap-probe mic $ADDR $TMPDIR/dump.bin 10
```

Atteso: `N packets, M bytes -> .../dump.bin` con N intorno a 300 (un pacchetto ogni ~30 ms mentre parli; in
silenzio le AirPods non mandano niente, quindi N è più basso se stai zitto). La sessione rimanda START ogni secondo
finché arriva audio, 5 volte in tutto. Con `no 0x58 audio` il modello non ha il microfono stereo o le AirPods hanno
ignorato START.

## 6. mic-probe file: decodificare e ascoltare

```bash
cargo run -q -p linpods-mic --bin mic-probe -- file $TMPDIR/dump.bin $TMPDIR/out.wav
pw-play $TMPDIR/out.wav
```

Atteso: la tua voce, chiara, a velocità normale, con +12 dB di guadagno come in WPods. Note:

- voce accelerata o rallentata: la frequenza reale dei frame non è 64 kHz;
- gracchiante o a scatti: decoder o pacchetti persi (annota il numero di pacchetti e AU stampato);
- troppo bassa o distorta sui picchi: il guadagno (vedi sotto).

Cancella i file quando hai finito: `rm $TMPDIR/dump.bin $TMPDIR/out.wav`.

## 7. L'app

```bash
(cd ui && npm run build)
cargo run -p linpods
```

Al primo avvio compare la pagina di benvenuto: "Accetta e inizia" la chiude per sempre (salvato in
`~/.config/linpods/settings.json` con tema e lingua). Il log nel terminale racconta tutto, righe `linpods: ...`:

1. `connected AirPods: [...]` con le tue (da segnali D-Bus di BlueZ, nessun poll);
2. `AAP session open to <nome> (<indirizzo>)`;
3. `virtual mic linpods-mic up`; il microfono delle AirPods si accende solo quando un'app registra da `linpods-mic`
   (`mic capture started`, `mic Starting`, `mic Live` appena parli) e si spegne quando smette (`mic capture stopped`).

Chiudere la finestra la nasconde: l'app resta nel tray (menu: Apri linpods, Avvia all'accesso, Esci). Esci, Ctrl+C o
`kill` chiudono pulito (`linpods: bye`).

Nella finestra: batteria, orecchie e modalità di ascolto si aggiornano da sole. Cambia modalità dalla UI (Non attivo,
Cancellazione rumore, Trasparenza, Adattivo) e verifica che le AirPods cambino davvero; prova anche un interruttore
(es. Rilevamento orecchio) e il lato del microfono. Un comando non scritto dà il toast "Gli AirPods non hanno
risposto" e la UI torna al valore vero. Spegni le AirPods (o mettile nella custodia chiusa): la sessione si chiude, la sorgente
`linpods-mic` sparisce, e alla riconnessione l'app riapre tutto da sola entro qualche secondo.

## 8. Microfono e A2DP insieme

Con l'app aperta e le AirPods connesse, fai suonare musica sulle AirPods (qualsiasi player), poi in un altro
terminale registra dalla sorgente virtuale parlando per una decina di secondi:

```bash
pw-record --target linpods-mic $TMPDIR/mic.wav
```

Mentre registra, controlla che la musica resti stereo e in A2DP:

```bash
pactl list sinks | grep -i a2dp      # il sink delle AirPods ha ancora un profilo/codec A2DP
wpctl status                         # nessun nodo "headset" o "handsfree" per le AirPods
```

Ferma `pw-record` con Ctrl+C e ascolta `pw-play $TMPDIR/mic.wav`: voce chiara, la musica nelle cuffie mai mono né
interrotta. Prova anche un'app vera (es. una chiamata nel browser) scegliendo "<nome> (stereo mic)" come microfono.

## 9. M2: parità con WPods

Tempo stimato: 40-60 minuti. Prima, una volta:

```bash
packaging/install-user.sh          # .desktop + icona in ~/.local/share, link ~/.local/bin/linpods (niente root)
scripts/fetch-models.sh            # modelli ONNX in ~/.local/share/linpods/models (modalità mic)
```

Il `.desktop` installato serve al portale GlobalShortcuts (hotkey su Wayland) e alle notifiche. Per togliere tutto:
`packaging/install-user.sh --uninstall`. Avvia l'app con `linpods` (o `cargo run -p linpods`) e tieni d'occhio il log.

Checklist, una riga per prova (atteso tra parentesi):

1. **Impostazioni salvate.** Cambia tema, lingua (es. العربية: pagina da destra a sinistra; poi torna all'italiano), un
   interruttore e la modalità mic; esci dal tray e riapri (tutto come lasciato; `~/.config/linpods/settings.json`
   ha permessi 600). Al primo attach il log dice `proximity keys stored for <indirizzo>`.
2. **Valori dell'host al riattacco.** Spegni Rilevamento orecchio e cambia il ciclo dello stelo; spegni e riaccendi
   le AirPods (al riattacco i valori tornano quelli scelti, scritti da `apply_saved`).
3. **Modalità mic.** In Impostazioni > Modalità microfono scegli Standard, Isolamento voce, Ampio spettro e un
   miglioramento della voce mentre registri con `pw-record --target linpods-mic $TMPDIR/m.wav` (log `mic chain
   (...) ready`, la voce cambia senza interruzioni; senza modelli le liste sono vuote e la pagina rimanda a
   `scripts/fetch-models.sh`). Un modello rotto dà il toast "Questo modello non si è caricato (M4/M0)".
4. **Mic acceso e spento.** Avvia e ferma `pw-record` più volte di fila, anche velocemente (START/STOP nel log
   sempre nell'ordine giusto, alla fine `mic NotActive` e nessun pacchetto 0x58).
5. **Mixer.** Nella pagina Mixer accendi un microfono USB o un'uscita (es. il monitor delle casse): lo senti nelle
   AirPods; il volume si muove trascinando; spegni il mixer (silenzio). `pw-cli ls Node | grep linpods-mixer`
   mostra i loopback solo mentre servono.
6. **Bassa latenza audio.** Attivala in Impostazioni: `pw-cli ls Node | grep linpods-keepalive` presente, sparisce
   quando la spegni o stacchi le AirPods.
7. **Hotkey.** Win+Alt+N cicla le modalità di ascolto, Win+Alt+V le modalità mic: la notifica (OSD) in basso al
   centro mostra prima l'attesa e poi il risultato; KDE può chiedere conferma delle scorciatoie la prima volta.
   Cambia una scorciatoia nella pagina Hotkey (mentre registri nessuna scorciatoia scatta). Senza AirPods la OSD dice
   "Prima connetti i tuoi AirPods".
8. **Popup nearby.** Disconnetti le AirPods dal PC (pulsante Disconnetti), chiudi la custodia, aspetta qualche
   secondo e riaprila vicino al PC: compare il popup in basso a destra (solo per coppie note, con chiavi, non
   connesse qui). Connetti (le AirPods si connettono, "Connesse"), poi riprova con "Non ora" (sparisce fino alla
   prossima apertura del coperchio). Win+Shift+A porta il fuoco sul popup.
9. **Ear pause.** Con musica in un player MPRIS (Elisa, Firefox, Spotify): togli un auricolare (pausa), rimettilo
   entro 15 s (riparte); togli entrambi e aspetta più di 15 s, poi rimettili (resta in pausa).
10. **Ducking.** Con Conversazione attiva e musica in riproduzione, parla: il volume dei player scende alla
    percentuale "Abbassa i contenuti a" e risale quando smetti; mentre un'app registra dal mic non scende.
11. **Batteria bassa.** Sotto il 10% arriva una notifica desktop, una sola per scarica.
12. **Avvio all'accesso.** Attiva "Avvia all'accesso" dal tray o dalle impostazioni: nasce
    `~/.config/autostart/linpods.desktop` con `--startup`; al login l'app parte nascosta nel tray.
13. **Connetti/Disconnetti.** Dalla home: Disconnetti (subito "Non connesse", nessun riattacco automatico),
    Connetti (si riconnettono in pochi secondi; se fallisce, toast "Impossibile connettersi").

## Se non funziona

Riporta l'output del passo che fallisce e il log di `cargo run -p linpods`. Dubbi noti, in ordine di probabilità:

- **Livello di sicurezza L2CAP.** Il core apre PSM 0x1001 con il livello predefinito di BlueZ. Se `watch` fallisce con
  "not opened" o "permission denied" mentre l'audio funziona, prova il livello Medium (cifrato): in
  `crates/core/src/session.rs`, in `Session::open`, dopo `socket.bind(...)`, aggiungere
  `socket.set_security(bluer::l2cap::Security { level: bluer::l2cap::SecurityLevel::Medium, key_size: 0 })?;`.
- **MTU 1691.** È il pacchetto AAP più grande, la stessa MTU di ricezione che usa WPods. Errori di lettura o pacchetti
  0x58 troncati (mic-probe stampa meno AU del previsto) possono venire da lì.
- **UUID AAP non pubblicato in SDP.** Alcune AirPods non annunciano l'UUID `74ec2172-0bad-4d01-8f77-997b2be0722a`: in
  quel caso `list` le trova solo se il product ID Apple (modalias `bluetooth:v004Cp....`) è nella tabella dei modelli.
  Annota `bluetoothctl info <indirizzo>` (righe `UUID:` e `Modalias:`).
- **Report 0x09/0x1D che arrivano tardi.** Il modello vero arriva col report 0x1D; fino ad allora vale quello del
  product ID. Le impostazioni arrivano col report 0x09: se non arriva entro 60 s la sessione si chiude e l'app la
  riapre al giro successivo (nel log: `closed: no settings report within 60 s`).
- **Playout fisso a 40 ms.** La sorgente suona 40 ms dietro il primo pacchetto di ogni frase. Se senti buchi o scatti
  con Wi-Fi o altro traffico Bluetooth, il margine è poco (`PLAYOUT_LATENCY` in `crates/mic/src/lib.rs`).
- **Guadagno.** +12 dB fissi come WPods (`MAKE_UP_GAIN` in `crates/mic/src/lib.rs`), tarati su AirPods Pro 2. Dove
  WPods ammorbidisce i picchi sopra -3 dBFS, qui vengono tagliati: se la voce forte distorce, abbassa il guadagno o
  serve un limitatore morbido.
- **Batteria.** Dal M2 il microfono streamma solo mentre un'app registra (o il mixer suona `linpods-mic`).
