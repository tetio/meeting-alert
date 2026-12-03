# Meeting Alert

Avisos de reunions d'Outlook 365 / Teams per a GNOME (Ubuntu 26.10, GNOME 51), escrit en Rust.

- Finestra d'avís (GTK4 + libadwaita, segueix el mode clar/fosc i el color d'accent) amb
  títol, hora, organitzador, ubicació, assistents i resum de la reunió.
- Avisos a 15, 10 i 5 minuts (configurable). Botons: **Uneix-te a la reunió**,
  **No m'avisis més** (cancel·la els avisos restants), **Recorda-m'ho més tard**.
- Icona a la barra superior (al costat del wifi/VPN) amb els minuts que falten, que només
  apareix quan hi ha una reunió en breu. Clic → detalls; menú → unir-se, agenda, actualitzar.

## Requisits

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev pkg-config
gnome-extensions enable ubuntu-appindicators@ubuntu.com   # ve activada per defecte a Ubuntu
```

## Instal·lació

```bash
./install.sh            # binari a ~/.local/bin, arrencada automàtica a ~/.config/autostart
meeting-alert --demo    # prova amb reunions de mostra, sense connectar a Microsoft
meeting-alert &
```

Tornar a executar `meeting-alert` quan ja corre obre la llista de properes reunions.

## Opció recomanada: calendari publicat (URL .ics)

No cal cap permís d'administrador:

1. Obre Outlook web (outlook.office.com) → ⚙️ Configuració → Calendari → **Calendaris compartits**.
2. A **Publica un calendari**, tria el calendari i **Pot veure tots els detalls**, i fes clic a **Publica**.
3. Copia l'**enllaç ICS** i posa'l a `~/.config/meeting-alert/config.toml`:
   ```toml
   ics_url = "https://outlook.office365.com/owa/calendar/.../calendar.ics"
   ```
4. Reinicia `meeting-alert`.

L'enllaç és secret: qui el tingui pot veure el calendari. El fitxer de configuració es desa
amb permisos `600`. Si la secció «Publica un calendari» no apareix, és que IT l'ha desactivada.
Outlook actualitza el calendari publicat amb un cert retard, normalment d'uns minuts. Les
reunions creades a l'últim moment poden arribar tard.

## Alternativa: Microsoft Graph

El calendari es llegeix amb Microsoft Graph (`/me/calendarView`, només lectura). Dues opcions
(`~/.config/meeting-alert/config.toml`, es crea el primer cop):

1. **Comptes en línia de GNOME** (`auth = "auto"` o `"goa"`): Configuració → Comptes en
   línia → Microsoft 365. Si el teu tenant no permet l'aplicació de GNOME, fes servir l'opció 2.
2. **Codi de dispositiu** (`auth = "device-code"`): cal un *client_id* d'una aplicació
   registrada a Microsoft Entra ID:
   - portal.azure.com → Microsoft Entra ID → App registrations → New registration
     (comptes «només d'aquesta organització»).
   - Authentication → *Allow public client flows* = **Yes**.
   - API permissions → Microsoft Graph → Delegated → `Calendars.Read`, `User.Read`
     (si el tenant no permet consentiment d'usuari, demana a IT el *admin consent*).
   - Copia l'*Application (client) ID* a `client_id` i, si vols, el *Directory (tenant) ID* a `tenant`.

   En arrencar sortirà una finestra amb un codi per introduir a microsoft.com/devicelogin.
   El refresh token es desa al clauer de GNOME. `meeting-alert --logout` l'esborra.

## Arquitectura

| Mòdul | Funció |
|---|---|
| `src/main.rs` | Bucle GTK, planificador d'avisos (tick cada segon), sincronització periòdica |
| `src/graph.rs` | Client de Microsoft Graph i model `Meeting` |
| `src/ics.rs` | Calendari publicat: analitzador iCalendar, recurrències, zones de Windows |
| `src/auth.rs` | Tokens: GNOME Online Accounts (D-Bus/zbus) o device code + clauer (oo7) |
| `src/tray.rs` | Icona StatusNotifierItem (ksni) amb etiqueta de minuts |
| `src/ui.rs` | Finestres libadwaita: avís, inici de sessió, agenda |

La UI corre al fil principal de GLib; la xarxa i el D-Bus en un runtime Tokio en segon pla.
