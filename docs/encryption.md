# Encryption at rest

The message log, analysis corpus, persona vault and generated persona cards
are sealed with the database key. By default `crypt.required = true` refuses
startup without a key. With `required = false` and no key, persistent logging
and personas are off. There is no plaintext logging mode in the running bot.

This does not encrypt the operating system, configuration, installed character
card, Signal downloads, journal or cards deliberately exported in the clear.
Some video previews briefly require a 0600 temporary copy of the input.
The queue and unsent drafts use a separate process-only key and do not survive
a restart.

## Threat model

What this protects against:

- **A disk pulled out of the laptop.** Provided the key is not on that disk,
  which is what the systemd credential below is for.
- **A backup copied somewhere else.** Snapshots, `rsync -a`, a borg repository
  on a NAS: all of them carry sealed records and nothing else.
- **A snapshot restored on another machine.** Same reason.
- **Reading the files by accident.** `grep` through the state directory, a
  misdirected `cat`, a log aggregator that wandered in: all of them get bytes.

What it does not protect against, and no amount of encryption would:

- **Anything running as this user while the bot is running.** The key is in the
  process and the plaintext passes through it. The 0700 directories, the 0600
  files and the systemd sandboxing in `chaishire.service` are what narrow that.
- **Root on the machine.**
- **The model.** A persona is built by sending someone's messages to a local
  llama-server. That is the point of the feature, and it is why it only ever
  talks to 127.0.0.1.
- **Signal itself.** The bot is a Signal client. Everything it sees, Signal's
  own storage on that machine has also seen.

## The key

Tried in three places, in this order:

1. **A systemd credential**, `$CREDENTIALS_DIRECTORY/chai-db-key`. The only one
   of the three that a stolen disk does not also hand over, because
   `systemd-creds` can seal it to the machine's TPM.
2. **`$CHAI_DB_KEY`**, 64 hex characters. For a container or a one-off run.
3. **`crypt.key_file`**, default `~/.local/state/chaishire/db.key`, which must
   be mode 0600 or it is refused rather than used.

`chaishire --keygen` writes the key file, once, and will not overwrite one: a
lost key is unreadable data, so clobbering it has to be a deliberate `rm`.

### Sealing it to the machine

```
systemd-creds encrypt --name=chai-db-key ~/.local/state/chaishire/db.key ~/.config/chaishire/chai-db-key.cred
```

Then uncomment `LoadCredentialEncrypted=` in `chaishire.service`,
`systemctl --user daemon-reload`, restart, and delete the plaintext key file.
From then on the key exists in the TPM and in the running process, and a copy of
the disk is a copy of ciphertext.

Three things to know, because this is a **user** unit and not a system one:

- **The host key is not available to an unprivileged user.**
  `/var/lib/systemd/credential.secret` is root-only, so an unprivileged
  `systemd-creds encrypt` falls back to the TPM alone. That is the stronger
  option anyway, and `--with-key=tpm2` asks for it explicitly.
- **The TPM device has to be reachable by the user.** `/dev/tpmrm0` is usually
  `root:tss` and mode 0660, so the account needs to be in the `tss` group or the
  decrypt fails at startup with a permission error rather than a crypto one.
  `journalctl --user -u chaishire -n 20` says which.
- **`chaishire --check` from a shell will report no key, and be wrong.** A
  credential only exists inside the unit's environment, so a check run from a
  terminal cannot see it. `systemctl --user show -p LoadCredentialEncrypted
  chaishire` is what confirms the wiring, and the service's own startup line in
  the journal is what confirms the key.

What that costs: the TPM is tied to the machine and to a measured boot state.
Re-enrolling after a firmware change, a new machine or a restored image means
decrypting the credential while the old state is still available, or starting the
database again from nothing. **Back the hex key up somewhere else before sealing
it**, or accept that the data is machine-bound on purpose. A firmware update
that changes the measured boot state is the common way to find out which of
those you chose.

## What is sealed, and how

XChaCha20-Poly1305, a fresh 24-byte random nonce per record, from
`/dev/urandom`. The long nonce is the point: at 192 bits, random nonces need no
counter that survives restarts, which is the thing that would otherwise have to
be got right on a laptop that loses power.

Every record carries additional authenticated data naming where it lives:
`chai-log-v1:<day>`, `chai-corpus-v1:<group>:<subject>`,
`chai-persona-v1:...`, `chai-card-v1:...`. So a sealed record cannot be moved
into another day, another person, another room or another kind of file without
the open failing. A tampering oracle is avoided by giving every failure the same
message: wrong key, wrong place and edited bytes are indistinguishable to a
caller.

Day files use dates. Corpus and profile file names use digests of group and
sender IDs to keep arbitrary input out of paths. These names are not secrets.

Records that will not open are counted and reported rather than silently
skipped, because silently skipping is how an edited file looks clean. A torn tail,
which is what a kill during a write leaves, ends the read quietly.

## The dependency argument

The project's rule is few dependencies, and a new crate needs an argument. This
is the case where writing it by hand is worse than taking one: AEAD
construction, constant-time tag comparison and nonce handling are exactly the
code that looks right and is not.

So `chacha20poly1305` (RustCrypto, no_std, widely reviewed) and `zeroize`, which
arrives with it anyway and is what wipes the key on drop. Nothing else:
randomness is `/dev/urandom` through `std::fs`, hex is twenty lines, and there is
no passphrase KDF because there is nobody at a keyboard when a systemd unit
starts.

## Migration

Day files written before encryption are plaintext `.jsonl`. On the first start
with a key they are read, resealed as `.chai` and the plaintext deleted. The
merge is idempotent by content, so an interrupted migration cannot duplicate
records on a retry. Both forms are read while that is in progress, so nothing
goes missing in between.

Nothing migrates personas or corpus files, because they did not exist before
encryption did.

## Getting the key back out of the TPM

If the only copy is the sealed credential, it is still recoverable **on that
machine, while its boot state is unchanged**. Two things to try, in order:

```sh
ls -l ~/.local/state/chaishire/db.key                 # still there? back up the hex now
systemd-creds decrypt --name=chai-db-key ~/.config/chaishire/chai-db-key.cred -
```

The second prints the hex key on stdout. Put it somewhere off the machine, which
is the backup that sealing was supposed to be paired with. It needs the same user
and TPM access, which is exactly what the service already has, so if the bot
starts the decrypt works.

## Losing the key

The log, the analysis database and every persona become unreadable, including by
you. There is no recovery path and deliberately no second copy on the machine.

The bot says so rather than behaving oddly: a start that finds sealed records it
cannot open prints `THE DATABASE KEY DOES NOT MATCH THE LOG` with the day and the
count, because the only other symptom is summaries that come back empty.

Starting again is cheap as long as nothing has accumulated yet:

```sh
systemctl --user stop chaishire
rm -rf ~/.local/state/chaishire/log ~/.local/state/chaishire/corpus ~/.local/state/chaishire/personas
rm -f  ~/.local/state/chaishire/db.key ~/.config/chaishire/chai-db-key.cred
chaishire --keygen
# back the hex up off the machine, then seal it again if you want to
systemctl --user start chaishire
```

What that costs: the message log, so `/summarize` loses whatever window it had;
the analysis database, which is empty unless personas were on; and any personas,
which is nothing until the first build. What survives: the exclusion list that
`/forget me` writes, which is deliberately plain text, and the character card,
which is not sealed because signal-cli has to read it.

## Checking it

```sh
chaishire --check          # says where the key came from, or that there is none
deploy/doctor.sh           # sealed vs plaintext file counts, key mode, who owns it
```

`doctor.sh` prints no message contents and no key material, only counts, modes
and owners.
