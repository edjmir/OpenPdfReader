# Running CI on your own Forgejo server

`.forgejo/workflows/ci.yml` builds, lints and tests the project on every push
to `main` and on every pull request. Forgejo does not run it by itself: a
**runner** — a small program on some machine — picks the jobs up and runs them
in containers. `commits.yml`, beside it, checks the commit messages. This is how to set one up. Commands are for Linux.

## What you need

- A machine that can run **Docker** (or Podman). It can be the server that
  hosts Forgejo or a different one; a different one is safer (see the last
  section).
- Admin access to your Forgejo (to get a registration token).
- Roughly 4 GB of RAM and a few GB of disk free for the Rust build.

## 1. Check that Actions are on

Open the repository in the browser. If there is an **Actions** tab, they are
on. If not, set this in Forgejo's `app.ini` and restart Forgejo:

```ini
[actions]
ENABLED = true
```

Also make sure Actions is enabled for the repository itself (repository
**Settings**, the *Actions* / *Advanced settings* section).

You do **not** need `DEFAULT_ACTIONS_URL`: the workflow names its actions by
full `https://github.com/...` URL.

## 2. Install Docker on the runner machine

```bash
# Fedora:  sudo dnf install docker  (or podman) ; Debian/Ubuntu: sudo apt install docker.io
sudo systemctl enable --now docker
```

## 3. Download the runner

Get the newest `forgejo-runner` for your CPU from
<https://code.forgejo.org/forgejo/runner/releases> (look for
`forgejo-runner-<version>-linux-amd64`), then:

```bash
sudo useradd --system --create-home --shell /bin/bash --groups docker runner
sudo mkdir -p /opt/forgejo-runner && cd /opt/forgejo-runner
sudo curl -L -o forgejo-runner "<the download link you copied>"
sudo chmod +x forgejo-runner
sudo chown -R runner: /opt/forgejo-runner
```

## 4. Get a registration token

In Forgejo: **Site administration → Actions → Runners → Create new runner**
(that makes the runner available to every repository), or, for just this
repository, **Repository settings → Actions → Runners**. Copy the token.

## 5. Register it

The label is how jobs find the runner: the workflow says
`runs-on: ubuntu-latest`, so the runner must offer exactly that label, mapped
to an image that is **Ubuntu 24.04 or newer and has `sudo`**:

```bash
sudo -u runner -i
cd /opt/forgejo-runner
./forgejo-runner generate-config > config.yml
./forgejo-runner register --no-interactive --config config.yml \
  --instance https://edjmir.com \
  --token <THE-TOKEN> \
  --name edjmir-runner \
  --labels "ubuntu-latest:docker://catthehacker/ubuntu:act-24.04"
```

Why that image: the project needs **poppler-glib 23.8 or newer**, and Ubuntu
22.04 only has 22.02, so a 22.04 image cannot build it. The `catthehacker`
images include `sudo` and the tools the workflow's `apt-get` step uses; a plain
`node` image does not. If the tag above does not exist, look at the
`catthehacker/ubuntu` page on Docker Hub for the newest `act-24.04` (or later)
tag.

## 6. Run it as a service

```ini
# /etc/systemd/system/forgejo-runner.service
[Unit]
Description=Forgejo Runner
After=docker.service network-online.target
Wants=network-online.target

[Service]
User=runner
WorkingDirectory=/opt/forgejo-runner
ExecStart=/opt/forgejo-runner/forgejo-runner daemon --config config.yml
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now forgejo-runner
sudo systemctl status forgejo-runner
```

## 7. Check that it works

- **Site administration → Actions → Runners** should list `edjmir-runner` as
  *Idle*.
- Open a pull request (see [CONTRIBUTING.md](../CONTRIBUTING.md)). The repository's **Actions** tab shows the run.
- The first run compiles everything from scratch and takes a while; later runs
  reuse the cache and are much faster.

## If something goes wrong

| Symptom | Likely cause |
|---|---|
| The job waits forever ("no matching runner") | The runner's label is not exactly `ubuntu-latest`, or it is offline. Re-check step 5 and the service status. |
| `sudo: command not found` | The image is not a `catthehacker` one. |
| `The system library poppler-glib ... required by crate` / version error | The image is Ubuntu 22.04. Use a 24.04 image. |
| `Cannot connect to the Docker daemon` | The `runner` user is not in the `docker` group, or Docker is not running. |
| Cannot reach `uses: https://github.com/...` | The runner machine has no internet access to github.com. |

## Security note

Anyone who can get a workflow to run executes code on the runner. Docker access
is close to root on that machine. With a **public repository**, do not let
strangers' pull requests run automatically (keep Forgejo's approval step for
first-time contributors), and prefer a runner on a separate machine or virtual
machine rather than on the server that holds your Forgejo data.
