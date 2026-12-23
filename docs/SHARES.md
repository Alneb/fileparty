# Share links

A share link opens one file, a selection or a folder for people without an account.

```ini
[global]
  hist: /var/lib/fileparty/hist
  shr: /share                    # the address of all links: /share/KEY/
  shr-site: https://files.example.com/    # when the app is opened under another name
```

Right-click a file or folder and choose **share**. You can set:

- **access**: read, upload, move, delete, or direct links only. Never more than you have yourself;
- **a password**: the visitor enters it once, and the browser remembers it for a week;
- **an expiry**: afterwards the link is dead, and can be revived for a day;
- **your own key** instead of a random one.

The control panel (**Shares**) lists your links with a QR code, and extends or deletes them.

A link with only upload permission is a drop box: people can send files and see nothing.

## What a visitor can do

A visitor stays inside the shared folder and has only the access you chose. Every request checks the
link again, and also your own permissions: if you lose access to the folder, so do your links. An
account's password does nothing under `/share/`, and the app there loads nothing from outside it, so
a proxy can open that path alone ([REVERSE-PROXY.md](REVERSE-PROXY.md)).

## Options

| option | default | |
|---|---|---|
| `shr` | off | the folder name of all links |
| `shr-who` | `auth` | who may create links: `no`, `a` (admins), `auth` (everyone signed in) |
| `shr-adm` | none | accounts that see and edit everyone's links |
| `shr-exp-max` | none | longest lifetime, in minutes |
| `shr-kmin` | `12` | shortest key somebody may choose |
| `shr-rt` | `1440` | minutes in which an expired link can be revived |
| `shr-pw-ip`, `shr-pw-key` | `5,10`, `20,10` | wrong passwords per address and per link, within minutes, before a pause |
| `shr-unlock` | `168` | hours a browser remembers a link's password |
| `shr-db` | in `hist` | where the links are stored |
