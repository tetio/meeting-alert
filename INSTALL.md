# Manual d'instal·lació – Meeting Alert

Avisos de reunions d'Outlook 365 / Teams per a Ubuntu (GNOME).
Provat a Ubuntu 26.10 amb GNOME 51.

---

## 1. Requisits

### Paquets del sistema

```bash
sudo apt install -y build-essential pkg-config libgtk-4-dev libadwaita-1-dev
```

### Rust (versió 1.88 o superior)

Si encara no tens Rust instal·lat:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source ~/.cargo/env
```

Per comprovar la versió: `rustc --version`

### Icona de la barra superior

La icona fa servir l'extensió **Ubuntu AppIndicators**, que Ubuntu porta activada per defecte. Per comprovar-ho:

```bash
gnome-extensions info ubuntu-appindicators@ubuntu.com | grep State
```

Si no diu `ACTIVE`:

```bash
gnome-extensions enable ubuntu-appindicators@ubuntu.com
```

### Teams (opcional)

Si vols que les reunions s'obrin a l'aplicació de Teams i no al navegador, instal·la
[teams-for-linux](https://github.com/IsmaelMartinez/teams-for-linux/releases) (paquet `.deb`).

---

## 2. Compilar i instal·lar

Des de la carpeta del projecte:

```bash
./install.sh
```

L'script fa això:

- compila l'aplicació en mode release;
- copia el programa a `~/.local/bin/meeting-alert`;
- l'afegeix al menú d'aplicacions;
- el configura perquè s'obri sol en iniciar la sessió.

No cal `sudo`.

---

## 3. Connectar el calendari d'Outlook

L'aplicació llegeix el calendari publicat d'Outlook. Així no cal demanar cap permís a l'administrador.

1. Obre **outlook.office.com** al navegador.
2. Ves a ⚙️ **Configuració → Calendari → Calendaris compartits**.
3. A **Publica un calendari**, tria:
   - Calendari: **Calendari**
   - Permisos: **Pot veure tots els detalls**
4. Fes clic a **Publica**.
5. Copia l'**enllaç ICS**. És el que acaba en `calendar.ics`.

Executa l'aplicació un cop perquè creï el fitxer de configuració:

```bash
meeting-alert --list
```

Obre `~/.config/meeting-alert/config.toml` i enganxa l'enllaç **entre cometes** a la línia que ja hi ha:

```toml
ics_url = "https://outlook.office365.com/owa/calendar/…/calendar.ics"
```

> ⚠️ L'enllaç és secret: qui el tingui pot veure el teu calendari. No el comparteixis.
> Si algun dia l'has de revocar, torna a **Publica un calendari** i fes clic a
> **Deixa de publicar**.

Per comprovar que funciona:

```bash
meeting-alert --list
```

Hauries de veure les reunions de les properes 24 hores.

---

## 4. Posar-lo en marxa

```bash
meeting-alert &
```

A partir d'ara s'obrirà sol cada cop que iniciïs la sessió.

- **Avisos:** 15, 10 i 5 minuts abans de cada reunió.
- **Icona a la barra superior:** apareix quan falten 15 minuts o menys i mostra els minuts que queden.
- **Menú de la icona:** unir-se a la reunió, veure les properes reunions, actualitzar o sortir.
- Si tornes a executar `meeting-alert` mentre ja està en marxa, s'obre la llista de properes reunions.

Per provar com queden els avisos sense dependre del calendari:

```bash
meeting-alert --demo
```

---

## 5. Opcions de configuració

Totes són a `~/.config/meeting-alert/config.toml`:

| Opció | Valor per defecte | Què fa |
|---|---|---|
| `alerts` | `[15, 10, 5]` | Minuts d'antelació de cada avís |
| `poll_interval_secs` | `180` | Cada quants segons es torna a llegir el calendari |
| `always_show_tray` | `false` | Mostra sempre la icona a la barra, encara que no hi hagi cap reunió propera |
| `teams_app` | `true` | Obre les reunions de Teams a teams-for-linux (`false` = navegador) |
| `ignore_free` | `false` | No avisis de les reunions marcades com a «lliure» |

Després de canviar la configuració, reinicia l'aplicació: fes servir «Surt» al menú de la icona i torna a executar `meeting-alert &`.

---

## 6. Problemes freqüents

| Problema | Solució |
|---|---|
| `TOML parse error … string values must be quoted` | Falten les cometes a `ics_url = "…"` |
| No surt la icona a la barra | Activa l'extensió AppIndicators (vegeu l'apartat 1) |
| Una reunió nova no surt | Outlook actualitza el calendari publicat amb uns minuts de retard |
| No apareix «Publica un calendari» a Outlook | L'administrador ho ha desactivat. Consulta l'alternativa amb Microsoft Graph al `README.md` |
| La reunió s'obre al navegador i no a Teams | Comprova `xdg-mime query default x-scheme-handler/msteams`. Ha de sortir `teams-for-linux.desktop` |

Per veure els errors en directe, atura l'aplicació («Surt» al menú de la icona) i executa-la des d'un terminal:

```bash
meeting-alert
```

---

## 7. Desinstal·lar

```bash
pkill -x meeting-alert
rm -f ~/.local/bin/meeting-alert \
      ~/.local/share/applications/net.portic.MeetingAlert.desktop \
      ~/.config/autostart/net.portic.MeetingAlert.desktop
rm -rf ~/.config/meeting-alert   # esborra també la configuració i l'enllaç ICS
```
