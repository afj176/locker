import { downloads, desktopVersion, examples, icon, remote, remoteLinks, repo, sample, compose, snippet, stores } from './ui.mjs'

const group = ['Getting started', 'Guides', 'Reference', 'About']
const source = (path, label) => `<a href="${repo}/blob/main/${path}">${label}${icon('arrow-up-right')}</a>`
const issues = `<a href="${repo}/issues">Locker issue tracker${icon('arrow-up-right')}</a>`
const pages = []
function page(section, slug, label, title, intro, body, tags = '') {
  pages.push({ group: group[section], slug, label, title, intro, body, tags })
}
page(0, '', 'Quickstart', 'Your first container',
  'Start a web server with Locker. Create a <code>locker.toml</code> file or bring your existing <a href="./compose/">Docker Compose</a> file.',
  `${examples()}
  <div class="step"><span>02</span><div><h2>Start the server</h2>
    ${snippet('locker up')}
    <p>Open <a href="http://localhost:8080/" target="_blank" rel="noopener">localhost:8080</a> in your browser.</p>
    <p>Run the command in the directory where you saved the file. Choose a short lowercase directory name such as <code>hello</code>. You should see the nginx welcome page. If port 8080 is taken, change the left side to <code>8081</code> and open that port instead.</p>
  </div></div>
  <div class="step"><span>03</span><div><h2>Check on your service</h2>
    ${snippet('locker ps\nlocker logs web')}
    <p>Change the host port in the file. Run <code>locker preview</code> to see the proposed update, then <code>locker up</code> to apply it.</p>
  </div></div>
  <div class="step"><span>04</span><div><h2>Stop the project</h2>${snippet('locker down')}
    <p>Locker stops the services and keeps named volumes. If you saved both examples in one directory, Locker prefers <code>locker.toml</code>. Choose a file explicitly with <code>locker up -f compose.yaml</code>.</p>
  </div></div>`, 'start nginx web hello world first run')

page(0, 'desktop','Locker Desktop','Get Locker Desktop',
  'The desktop app includes the Locker CLI and runtime. Choose your operating system and processor.',
  `${downloads()}
  <p><a href="${repo}/releases/tag/v${desktopVersion}">Version ${desktopVersion}</a> · <a href="${repo}/releases/download/v${desktopVersion}/SHA256SUMS-desktop">Checksums</a> · <a href="#verify">Verify a download</a></p>
  <p>Every installer has a Locker signature in a <code>.sig</code> file beside it in the release. The Windows app, CLI and installer also have timestamped publisher signatures. Apple has notarized the Mac installer, app and CLI.</p>
  <h2>Windows</h2><p>Open the downloaded .exe and follow the setup window. Stay online: setup downloads Microsoft’s WebView2 runtime if Windows does not have it. Setup adds Locker Desktop to Start and opens it when it finishes. If WSL2 is off, setup asks for administrator approval to turn it on. If Windows then needs a restart, restart and open Locker Desktop from Start. It finishes setting up the runtime itself.</p>
  <p>A new release can show <strong>Windows protected your PC</strong> until Microsoft SmartScreen has seen enough installs. Choose <strong>More info</strong>, confirm the publisher, then choose <strong>Run anyway</strong>.</p>
  <p id="stores">Locker Desktop is also in the <a href="${stores.microsoft}">Microsoft Store${icon('arrow-up-right')}</a> and on winget. Either one runs the same signed setup program without showing its window. When it finishes, open Locker Desktop from Start.</p>
  ${snippet(stores.winget,'plain')}
  <p>A store can list an earlier release than this page. Locker Desktop updates itself from there, like a direct download.</p>
  <h2>macOS</h2>
  <p>Choose Apple silicon for a Mac with an Apple M-series chip, or Intel for a Mac with an Intel processor. You can check in <strong>Apple menu → About This Mac</strong>.</p>
  <p>Double-click the downloaded <code>.pkg</code> and follow the instructions in Installer. Stay online while Locker downloads Lima and sets up its private Linux virtual machine. Apple virtualization is required.</p>
  <p>In Finder, choose <strong>Go → Home → Applications</strong> and open <strong>Locker Desktop</strong>.</p>
  <h2>Linux</h2><p>Open a terminal in your downloads folder and run <code>sh</code> followed by the verified filename. For Linux x64, use the following command.</p>
  ${snippet('sh ./locker-desktop-linux-x86_64.run')}
  <p>Use a glibc desktop with GTK 3, WebKitGTK 4.1 and unprivileged user namespaces.</p>
  <h2 id="apparmor">Ubuntu 24.04 and later</h2>
  <p>Ubuntu lets only programs with an AppArmor profile make user namespaces, and Locker runs containers in them. The installer stops at its isolation check and prints one command that ends in <code>locker apparmor | sudo sh</code>. Run that command once for your account, then run the installer again. If Locker is already installed, for example after you upgrade Ubuntu, use the short form.</p>
  ${snippet('locker apparmor | sudo sh')}
  <p>The first half prints a short script. Run it alone to read it first. As root, the script writes one profile for the Locker programs in your home folder to <code>/etc/apparmor.d</code> and loads it. The profile covers each release you install there, so updates keep working. The script’s own comments say how to undo it.</p>
  <h2 id="packages">Debian, Ubuntu and Fedora packages</h2>
  <p>To install Locker Desktop for every account on a machine, use a package instead of the <code>.run</code> file. Download the one for your system: Debian and Ubuntu <a href="${repo}/releases/download/v${desktopVersion}/locker-desktop-linux-x86_64.deb">x64</a> or <a href="${repo}/releases/download/v${desktopVersion}/locker-desktop-linux-aarch64.deb">ARM64</a>, Fedora <a href="${repo}/releases/download/v${desktopVersion}/locker-desktop-linux-x86_64.rpm">x64</a> or <a href="${repo}/releases/download/v${desktopVersion}/locker-desktop-linux-aarch64.rpm">ARM64</a>. Then install it from your downloads folder.</p>
  ${snippet('sudo apt install ./locker-desktop-linux-x86_64.deb')}
  ${snippet('sudo dnf install ./locker-desktop-linux-x86_64.rpm')}
  <p>The package manager adds GTK 3 and WebKitGTK 4.1. The programs go to <code>/usr/lib/locker</code>, with <code>locker</code> and <code>locker-desktop</code> on the PATH and Locker Desktop in the application menu. Projects, images and volumes stay in each account’s home folder. On Ubuntu 24.04 and later the <code>.deb</code> installs Locker’s AppArmor profile itself.</p>
  <p>The package manager owns this copy. <strong>Settings</strong> says so, and <code>locker update</code> and <code>locker uninstall</code> change nothing. The packages are not in a repository yet: to update, install the package of a newer release the same way. To remove Locker, run <code>sudo apt remove locker-desktop</code> or <code>sudo dnf remove locker-desktop</code>. Your projects and volumes stay.</p>
  <p>If you installed the <code>.run</code> file before, run <code>locker uninstall</code> first. That copy sits in your home folder and usually comes first on the PATH.</p>
  <h2 id="verify">Verify a download</h2>
  <p>Windows lists the publisher under <strong>Properties → Digital Signatures</strong>. On a Mac, run <code>pkgutil --check-signature</code> followed by the path of the <code>.pkg</code>.</p>
  <p>Each download also has a Locker signature in a <code>.sig</code> file beside it in the release. To check it yourself, use a checkout of the Locker repository at the matching release, Python 3.11 or later and OpenSSL. Set <code>file</code> to the download and keep its <code>.sig</code> in the same directory. Expect <code>Verified OK</code>. The same check works for the Linux node archives.</p>
  ${snippet(`file=locker-desktop-linux-x86_64.run
python3 scripts/ci/release.py desktop-key ${desktopVersion} > locker-public.der
openssl rsa -RSAPublicKey_in -inform DER -in locker-public.der -pubout -out locker-public.pem
openssl dgst -sha256 -verify locker-public.pem -signature "$file.sig" \\
  -sigopt rsa_padding_mode:pss -sigopt rsa_pss_saltlen:32 "$file"`,'plain')}
  <h2>Updating an older installation</h2>
  <p>If you’re on 0.2.14 or earlier, Locker first installs 0.2.15 so it can verify updates signed with the new key. The next check picks up the latest version. To check sooner, run <code>locker update</code> again. If Settings shows a newer installed version, choose <strong>Quit Locker</strong> and reopen the app. Your projects keep running.</p>
  <p>Does that update say the signed release metadata expired? Then the step through 0.2.15 has ended. Download the current version as described above and install it over the old one.</p>
  <h2>Open projects</h2><p>Choose <strong>Open project</strong> and select one or more <code>locker.toml</code> or <a href="../compose/">Docker Compose</a> files. Review the proposed changes and choose <strong>Start project</strong> when ready. Opening a file leaves services untouched.</p>
  <p><strong>Projects</strong> shows saved files and active local supervisors. Switch between projects to view services, logs and resource usage. Files with the same project name control the same supervisor. Give independent projects different names.</p>
  <h2 id="remotes">Remote machines and clusters</h2>
  <p>Open <strong>Remotes</strong> to connect to a Linux machine or an enrolled Locker cluster. Choose <strong>Forget</strong> to remove the connection with its update and backup schedules. Remote services keep running, and backups already saved stay on this computer. On an Android phone, <a href="../remote/">Locker Remote</a> starts, stops and checks the services on single machines.</p>
  <p>For one machine, configure a trusted OpenSSH alias and verify its host key. Choose <strong>Add machine</strong>, enter the alias and save it. In the connection list, choose <strong>Runtime → Install Locker</strong>. Check the destination and version, then confirm. Choose <strong>Open</strong> to manage the machine.</p>
  <p>Choose <strong>Deploy project</strong> to review a trusted <code>locker.toml</code> or Compose project. Preview sends resolved settings, environment values and declared files to that machine. Use published images. Local builds and host bind mounts are unsupported. Confirm the machine, project and service changes before deploying. Choose <strong>Logs</strong> on an instance to inspect it or open <strong>Terminal</strong>.</p>
  <p>For a cluster, choose <strong>Create cluster</strong> with a native project, or <strong>Import cluster</strong> with a private <code>operator.locker-id</code> file. <a href="../clusters/#remotes">Prepare the Linux hosts and deploy your project</a>.</p>
  <h2 id="runtime">Manage remote runtimes</h2>
  <p>Open <strong>Runtime</strong> on a machine or cluster to compare installed versions with the latest signed release. Desktop verifies the Linux package and sends it over SSH to a regular user on an x64 or ARM64 machine. A machine with Ubuntu 24.04 or later needs a one-time <a href="#apparmor">AppArmor</a> step. The first install stops at its isolation check and shows one command. Sign in to the machine as that user, paste the command, then install again.</p>
  <p>The command adds an AppArmor profile for the folders Desktop installs into on a machine and on a cluster node, so later updates keep working. It needs <code>sudo</code>. To add the same profile yourself, for example before the first install, run this on the machine as that user.</p>
  ${snippet(`sudo tee /etc/apparmor.d/locker-remote-$(id -u) > /dev/null <<EOF
abi <abi/4.0>,
profile locker-remote-$(id -u) "$HOME/.locker/{engine,fleets/*/*/engine}/releases/*/locker{,-project,-images,-runtime-v1}" flags=(unconfined) {
  userns,
}
EOF
sudo apparmor_parser -r /etc/apparmor.d/locker-remote-$(id -u)`,'plain')}
  <p>To undo it, run <code>sudo apparmor_parser -R</code> with the path of that file, then delete the file.</p>
  <p>A machine whose Locker came from a <a href="#packages">Linux package</a> shows as <strong>System package</strong> with its version. Desktop opens it and manages its services like any other machine. It installs and updates nothing there, because the package manager owns that copy: update it with the package of a newer release.</p>
  <img class="remote-example" loading="lazy" src="../../assets/runtime.webp" width="2120" height="1272" alt="Runtime showing the planned upgrade of three example voters from Locker 0.2.9 to 0.2.10.">
  <p><strong>Daily updates</strong> are optional for each connection. Desktop checks when due while open or in the tray. A failed upgrade pauses the schedule. <strong>Roll back</strong> restores the previous signed version and pauses daily updates. Running standalone supervisors keep their current binaries until restarted.</p>
  <p>Enable <strong>Start at boot</strong> on accounts with systemd user services and lingering. Cluster nodes reuse their original identities. Deploy standalone projects again after enabling startup. Desktop saves the resolved files and environment, including secrets, in a private file on that machine.</p>
  <p><a href="../clusters/#runtime">Review cluster upgrade requirements</a></p>
  <h2 id="global-services">Global services</h2>
  <p>Run a log forwarder or health reporter once on each eligible machine. Use matching versions of Desktop and the Linux runtime. Voters running versions before 0.2.13 cannot read a journal that contains a global service.</p>
  ${snippet('[lookout]\nmode = "global"\nimage = "alpine:3.22"\ncommand = ["tail", "-f", "/dev/null"]','toml')}
  <p>Add the service to a native cluster project. Open <strong>Remotes → Deploy project</strong> and preview its placement. In <strong>Services</strong>, check <strong>Target nodes</strong>. If you see <strong>No matches</strong>, compare the requested labels and resources with the nodes in your cluster.</p>
  <img class="remote-example" loading="lazy" src="../../assets/global-services.webp" width="2120" height="1700" alt="Lookout has one worker on each of three nodes. A second global service has no matching nodes.">
  <p>Control coverage with node labels. Omit replica counts, autoscaling and volumes. A new eligible voter gains a worker. A failed node’s copy returns when it rejoins. Rolling updates stop the old copy on one node, start the new one and wait for readiness before moving on.</p>
  <p>${source('examples/lookout/locker.toml','Complete Lookout example')} · <a href="#traffic">Manage cluster traffic</a></p>
  <h2 id="traffic">Manage cluster traffic</h2>
  <p>Update Desktop and every voter to ${desktopVersion}. In <strong>Remotes</strong>, open the cluster and choose <strong>Traffic</strong>. Deploy domains, addresses and TLS settings from <code>locker.toml</code> first.</p>
  <img class="remote-example" loading="lazy" src="../../assets/traffic.webp" width="2120" height="1576" alt="Example Traffic tab with 25 percent of requests going to green and a five request per second limit on orders.">
  <p>Choose a route and a second service as the canary. Both services need a health check, one published port and no volumes. Try 5% first. Check errors and latency in your application before increasing the share. Set it back to zero to send traffic to the original service. Each edit needs a preview and confirmation. Copy the final settings into <code>locker.toml</code> to keep them on the next deploy.</p>
  <p>Set a per-client limit and burst size on each path. Under <strong>Service traffic</strong>, choose round robin, least connections or adaptive balancing. The counts show open connections. Use a client to verify responses after a change or a shared TLS rotation.</p>
  <p><strong>Start here</strong> opens the configured ports on this computer. Check which networks can reach them. Keep Desktop running in the tray to serve requests. To close the local gateway while disconnected, choose <strong>All remotes → Stop here</strong> and confirm the project name.</p>
  <p><a href="#recovery">Back up and restore volumes</a></p>
  <h2 id="recovery">Back up and restore a volume</h2>
  <p>Seeing fewer verified copies during a disk scan? <a href="../clusters/#storage-verification">Check storage verification</a> and update the Linux voters to match Desktop.</p>
  <p>In <strong>Remotes</strong>, update the Linux runtime on every machine to match Desktop. On a cluster, choose <strong>Storage</strong> and select the volume name. On a single machine, choose <strong>Manage</strong> under <strong>Named volumes</strong>.</p>
  <img class="remote-example" loading="lazy" src="../../assets/recovery.webp" width="2120" height="1272" alt="Snapshot history and hourly backups for an example ledger volume in Locker Desktop.">
  <p><strong>Snapshot</strong> saves a version on the machine or cluster. <strong>Back up now</strong> saves a copy on this computer. Pause application writes first if your data needs a consistent transaction boundary.</p>
  <p>Choose <strong>Schedule</strong> to enable scheduled backups. The first is due immediately. Keep Desktop open or in the tray. Missed backups resume at the next launch. Check <strong>Backups → Backup location</strong> and protect that directory with disk encryption. Desktop keeps backups until you remove them.</p>
  <p>To recover data, choose <strong>Details → Verify</strong>. Stop the whole project and reopen the volume. Select the recovery point again and choose <strong>Restore</strong>. Confirm the exact project and volume. Locker saves a safety snapshot before replacing data. Choose <strong>Deploy project</strong> when ready to restart services. Stopping discards writable layers.</p>
  <h2>Container tools</h2>
  <p>Select a running project. The bottom panel has three tabs. Choose a container beside the tabs, then drag the top edge to resize the panel or expand it to fill the workspace.</p>
  <p><strong>Terminal</strong> runs <code>/bin/sh</code> inside the selected container. Commands can change the workload and its mounted data. Changing projects or containers disconnects the shell. Images without a shell can still use Files.</p>
  <p><strong>Files</strong> lets you browse directories and preview the first 64 KiB of a text file. The explorer is read-only. It lists symbolic links and the system directories <code>/dev</code>, <code>/proc</code> and <code>/sys</code> but does not open them.</p>
  <p><strong>Logs</strong> lets you narrow output by service, level and time. Press <kbd>Ctrl</kbd> + <kbd>F</kbd> to include or exclude text. Enter <code>timeout | retry</code> to match either word or <code>request.id=72</code> to find a JSON field. Times show when Desktop received each line.</p>
  <p>Open <strong>Resources</strong> above the panel for one or five minutes of live CPU, memory and task graphs. Select an instance or view all services. Hover to compare readings at the same time.</p>
  <p>Older projects keep running during an update. To enable Terminal and Files on an older supervisor, save any changes in writable layers, then stop the project and start it again from its file. Named volumes survive.</p>
  <h2>Manage local resources</h2>
  <p><strong>Images</strong> lets you pull an image, inspect its references, verify it offline and remove an idle tag. Shared layers stay cached.</p>
  <p><strong>Volumes</strong> shows which services mount your data. Stop the owning project before creating or deleting a named volume. Deletion is permanent and requires typing the full project and volume name.</p>
  <p><strong>Networks</strong> shows members, addresses and aliases. Pause a private bridge to test how services handle an interruption. Resume it before applying changes. Older supervisors may need a project restart to report networks.</p>
  <h2>Close, reopen and quit</h2><p>Closing the window keeps Locker in the system tray or Mac menu bar. Select <strong>Open Locker</strong> to restore it. If no tray is available, look for the minimized window. Choose <strong>Quit Locker</strong> in Settings or the tray menu to leave the app. Your projects keep running.</p>
  <h2>Updates</h2><p>Leave <strong>Settings → Daily updates</strong> on to receive signed releases from GitHub. Desktop checks when due on launch or while running in the tray. Use <strong>Update now</strong> to check and install right away. After an upgrade, choose <strong>Quit Locker</strong> and reopen the app to load the new version. Locker removes unused application versions and keeps your workloads and volumes.</p>
  <p>A copy installed from a <a href="#packages">Linux package</a> has no update settings. Its package manager updates it.</p>
  <p>Prefer the command line? <a href="../installation/">Install the CLI</a>.</p>`,'downloads app macos windows linux tray updates installer system requirements terminal shell file explorer resources graphs logs filters remotes ssh machines operator ubuntu apparmor user namespaces debian fedora deb rpm apt dnf package microsoft store winget')
page(0, 'installation','Install the CLI','Install the CLI',
  'Already using <a href="../desktop/">Locker Desktop</a>? The CLI is included. To install the command without the app, choose your terminal below.',
  `<p>Each command installs <code>locker</code> and its runtime from the signed Locker Desktop package of the current release and leaves the app out. It is the command Desktop includes, cluster commands and all.</p>
  <h2>Windows PowerShell</h2>
  ${snippet('Invoke-RestMethod https://locker.wiki/install.ps1 | Invoke-Expression','plain')}
  <p>Use Windows x64, then open a new terminal. The first <code>locker</code> command you run there sets up the runtime. Windows may ask for approval to turn on WSL2 and then for a restart. <a href="../../install.ps1">View the PowerShell script</a>.</p>
  <p>In a script or a CI job there is no terminal, and <code>locker</code> stops there instead of setting up the runtime. Run the setup file that the install command kept, once, before the first <code>locker</code> command. This works where WSL2 is already on.</p>
  ${snippet('& "$env:LOCALAPPDATA\\Locker\\package\\finish-setup.exe" --finish','plain')}
  <h2>Linux and macOS</h2>
  ${snippet('curl -fsSL https://locker.wiki/install.sh | sh','plain')}
  <p>The script chooses x64 or ARM64. Run it as a regular user. Add <code>~/.local/bin</code> to your PATH if needed. <a href="../../install.sh">View the shell script</a>.</p>
  <p>On Ubuntu 24.04 and later the installer stops at its isolation check and prints one command to run first. <a href="../desktop/#apparmor">Let Locker make user namespaces</a> with it, then run the install command again.</p>
  <p>These commands execute a hosted script. Review it first if you prefer. It downloads the Desktop package of one release from GitHub and checks it against the SHA-256 digest that the release wrote into the script. Setup starts no projects.</p>
  <h2>Check the installation</h2>${snippet('locker --version')}
  <p>Next, <a href="../">start your first container</a>.</p>
  <h2>Update or uninstall</h2>${snippet('locker update --check\nlocker update')}
  <p>An update installs the signed package of the newest release, again without the app. Locker also looks for one about once a day while you use it. <code>locker update --auto off</code> stops that.</p>
  <p id="earlier">Does <code>locker --version</code> print 0.2.2? That is the earlier standalone CLI. Run the install command above again to replace it with the current release.</p>
  <p>Use <code>locker uninstall</code> to remove the installation. Running workloads and named volumes stay in place. To stop a project first, run <code>locker down</code> in its directory.</p>
  <p>A copy from a <a href="../desktop/#packages">Linux package</a> leaves both to its package manager.</p>`,'download windows wsl linux macos unix apple setup update uninstall signed terminal command ubuntu apparmor')
// Locker Remote. `state` says which ways to get the app exist yet: see `remote` in ui.mjs.
function remotePage(state = remote) {
  const out = (href, label) => `<a href="${href}">${label}${icon('arrow-up-right')}</a>`
  const step = (number, title, html) => `<div class="step"><span>0${number}</span><div><h2>${title}</h2>${html}</div></div>`
  const get = state.play ? `<h2 id="get">Get the app</h2>
  <p>${out(remoteLinks.play, 'Get Locker Remote on Google Play')}.</p>` :
  `<h2 id="test">Become a tester</h2>
  <p>Google Play lets a new app go public once 12 people have tested it for 14 days. Joining is free and takes about two minutes. Leave whenever you like.</p>
  ${step(1, 'Join the testers group', `<p>Open the ${out(remoteLinks.group, 'Locker Remote testers group')} and sign in with the Google account your phone uses for Google Play. Then choose <strong>Join group</strong>, which appears once you are signed in.</p>
    <p>The group is only the list of who may install the test. It sends no email, and other members cannot see your address.</p>`)}
  ${step(2, 'Accept the test', `<p>Open the ${out(remoteLinks.test, 'Locker Remote test page')} with the same account and choose <strong>Become a tester</strong>.</p>`)}
  ${step(3, 'Install the app', `<p>${out(remoteLinks.play, 'Get Locker Remote on Google Play')} and stay in the test for 14 days. Google counts only the testers who stay for the whole two weeks.</p>
    <p>If Google Play says the app is not available, your membership has not reached Google Play yet. Check that you joined the group and accepted the test with the same account, then try again in a few hours.</p>`)}`
  const direct = state.apk ? `<h2 id="download">Install without Google Play</h2>
  <p><a href="${remoteLinks.apk}">Download locker-remote-android.apk ${icon('download-simple')}</a> from the latest Locker release. Open it on your phone and let Android install it.</p>
  <p>This copy does not update itself, so come back here for new versions. Google signs its own copy of the app, and Android will not install one copy over the other. Remove the first one, which also removes the machines saved in it.${state.play ? '' : ' Installing this way does not count toward the 12 testers.'}</p>` : ''
  return [
    'Start, stop and check the services on your Locker machines from an Android phone.' +
      (state.play ? '' : ' The app is in testing before it reaches Google Play, and it needs testers.'),
    `${get}${direct}
  <h2 id="needs">What you need</h2>
  <p>A 64-bit phone with Android 9 or newer. To use the app you also need a Linux machine with Locker 0.2.6 or later: one from the Linux <code>.run</code> file, one from a <code>.deb</code> or <code>.rpm</code> package, or one <a href="../desktop/#runtime">Locker Desktop</a> installed there. The <a href="../installation/#earlier">earlier standalone CLI</a> is too old for it. The machine must accept SSH from your phone with OpenSSH’s default settings: an Ed25519 host key, the curve25519-sha256 key exchange and the chacha20-poly1305 cipher.${state.play ? '' : ' Without one you can still join the test, and you count as a tester either way.'} An iPhone version is not out yet.</p>
  <p id="demo">To look around first, choose <strong>Add a machine</strong> and then <strong>Try the demo</strong>. The app opens a sample machine it carries inside. It is marked as a demo on every screen, and it connects to nothing.</p>
  <h2 id="does">What it does</h2>
  <div class="tour"><div><dl><dt>Machines</dt><dd>Save up to 32 machines by name, address, port and account.</dd>
  <dt>Host keys</dt><dd>Check a machine’s host key fingerprint before you save it. The app refuses to connect if the machine later presents a different key.</dd>
  <dt>Sign-in</dt><dd>The app makes one key on your phone. Paste it into <code>~/.ssh/authorized_keys</code>, or type the account password once and the app adds the key for you. The password is not stored.</dd>
  <dt>Services</dt><dd>List projects and services with their state and memory. Start, stop or restart a service and read its log.</dd></dl>
  <p>Clusters, the terminal, files and deploys stay in <a href="../desktop/#remotes">Locker Desktop</a> for now. Your phone connects straight to your machines, as the <a href="../privacy/#remote">privacy page</a> describes.</p></div>
  <img src="../../assets/locker-remote.webp" width="540" height="920" loading="lazy" alt="Locker Remote listing the services of two projects on a machine named atlas. Five of six are running."></div>
  <h2 id="report">Report a problem</h2>
  <p>Open an issue on the ${issues} and include your phone model and Android version.</p>`]
}
page(0, 'remote', 'Locker Remote', 'Locker on your phone', ...remotePage(),
  'android phone mobile app google play apk testers beta closed test ssh remote ios iphone demo sample try')
page(0,'concepts','Core concepts','How Locker works',
  'A project is a directory of services that Locker manages together. Each service describes an image, a command and the resources it needs.',
  `<h2>Two formats, one model</h2><p>Use a <a href="../manifest/">locker.toml</a> table for each service or import a supported <a href="../compose/">Compose file</a>, with any override files laid over it. Locker converts both into the same workload model. The directory name identifies the project unless you set a name explicitly.</p>
  <h2>Plan, preview, apply</h2>${snippet('locker plan\nlocker preview\nlocker up')}
  <p><code>plan</code> reads the file offline. <code>preview</code> compares it with the running project and cached images. <code>up</code> resolves images and checks the plan again before making changes.</p>
  <dl><dt>create / keep</dt><dd>Start a missing service or leave a matching one running.</dd><dt>replace / remove</dt><dd>Recreate a changed service or retire one you deleted from the file. Its private writable layer goes away.</dd><dt>scale / unknown</dt><dd>Change the replica count of a service that already runs several replicas or rolling updates, or wait for an image or build result before deciding. A single plain service that gains replicas shows as replace.</dd></dl>
  <h2>What stays on disk?</h2><p>Put persistent data in <a href="../volumes/">named volumes</a>. A project name scopes those volumes, so keep the same name when switching files.</p>`,'runtime lifecycle preview plan apply supervisor architecture')
page(1,'build','Build an image','Build an image',
  'Start with a directory containing index.html. Locker can build and serve that page using a recipe inside locker.toml.',
  `<h2>Describe the build</h2><p>Save this file beside your HTML. The build copies just the page into <code>/srv</code> and records a default command.</p>
  ${snippet(`[web]
ports = ["8084:8000"]

[web.build]
from = "python:3.13-alpine"
workdir = "/srv"
network = "none"
steps = [{ copy = "index.html" }]
command = ["python", "-m", "http.server", "8000"]`,'toml')}
  <h2>Build and run</h2>${snippet('locker up')}
  <p>Visit <a href="http://localhost:8084/">localhost:8084</a>. Edit the HTML, then run <code>locker up</code> again. Locker checks cached steps and rebuilds from the changed input.</p>
  <h2>Work with dependencies</h2><p>Build steps can reach the network unless the build table says <code>network = "none"</code>, as the example above does. Remove that line when a step needs the network. You can still set <code>network = "none"</code> on single <code>run</code> steps. Keep dependency lockfiles in a separate copy step before the application source. For a Dockerfile, use <code>build = "./site"</code> in a service table with a Dockerfile in that directory. Locker reads the instructions FROM, ARG, ENV, WORKDIR, COPY, RUN, CMD, ENTRYPOINT and EXPOSE, and USER only as 1000. It refuses the others, such as ADD.</p>`,'dockerfile multi-stage cache copy build')
page(1,'compose','Docker Compose','Bring your Compose file',
  'Locker reads supported Docker Compose files directly. Start by checking the plan for an existing project.',
  `<p>In <a href="../desktop/">Locker Desktop</a>, choose <strong>Open project</strong> and select the <code>.yaml</code> or <code>.yml</code> file. Review the changes before applying them. From the terminal, use these commands.</p>
  ${snippet('locker plan -f compose.yaml\nlocker preview -f compose.yaml\nlocker up -f compose.yaml')}
  <p>In a directory with only a Compose file, <code>locker up</code> finds it automatically. Locker looks for <code>locker.toml</code> first, then <code>compose.yaml</code>, <code>compose.yml</code> and their <code>docker-compose</code> equivalents.</p>
  <h2>Try a small service</h2>${snippet(compose,'compose')}
  <p>Open <a href="http://localhost:8080/">localhost:8080</a>. The unprivileged nginx image listens on port 8080 inside the container. Run <code>locker down</code> when finished.</p>
  <h2>Compatibility</h2><p>Locker supports images from Docker Hub and other registries, local <a href="../build/">Dockerfile builds</a> that use the common instructions, commands, environment variables, <code>.env</code> interpolation, TCP port mappings written as <code>HOST:CONTAINER</code> or in the long form, named volumes, relative bind mounts on Windows and Linux, and bridge networks. Health checks, restart policies, profiles and startup dependencies are also available.</p>
  <p>Locker refuses a Compose key it cannot honour when it reads the file, and says what to use instead. It accepts keys that only describe a project, such as <code>labels</code>, <code>x-</code> fields and <code>container_name</code>. Other services can reach a service by its <code>container_name</code> as well as its own name. An unsupported Dockerfile instruction stops <code>locker preview</code> or <code>locker up</code> instead.</p>
  <h2>More than one file</h2><p>When Locker finds the Compose file itself, it also reads <code>compose.override.yaml</code> beside it and lays it over the first file. To choose the layers yourself, give <code>-f</code> more than once. Locker then reads only the files you name. A later file replaces single values and adds to lists and tables, as Docker Compose does. Locker Desktop opens the one file you choose.</p>
  ${snippet('locker up -f compose.yaml -f compose.prod.yaml')}
  <h2>Profiles</h2><p>A service with <code>profiles</code> starts only when one of them is on. Turn a profile on with <code>--profile</code>, or list them in <code>COMPOSE_PROFILES</code> in your environment or <code>.env</code>.</p>
  ${snippet('locker up --profile debug')}
  <h2>Jobs that run first</h2><p>A service can wait for another to finish, such as a database migration. Give the dependency the condition <code>service_completed_successfully</code>. Locker starts the service once the job exits with success. It stops the launch if the job fails or takes more than two minutes. <code>locker ps</code> shows a finished job as <code>completed</code>. Each <code>locker up</code> runs the job again, as Docker Compose does.</p>
  <h2>Other registries and private images</h2><p>An image name that starts with a registry’s host, such as <code>ghcr.io/org/app:1.2</code>, comes from that registry over HTTPS. Sign in once to pull private images. Locker asks for a token or password and hides what you type. A script can pipe it in.</p>
  ${snippet('locker login ghcr.io --username NAME\nlocker logout ghcr.io')}
  <p>Locker checks the sign-in with the registry, then keeps it unencrypted in a file only your account can read, so use a token that can only read packages. Each machine pulls with its own sign-ins. Run <code>locker login</code> on a remote machine before you deploy a private image there.</p>
  <h2>What differs from Docker</h2><p>Locker runs every container as user 1000 without added privileges, whatever user the image asks for, so an image that needs root can fail. It refuses <code>privileged</code>, <code>cap_add</code>, <code>devices</code> and a <code>user</code> other than 1000. Ports are TCP and open on this computer only. A bind mount must stay inside the project folder, and a named volume starts empty.</p>`,'yaml docker-compose dockerfile env_file migration compatibility override profiles registry ghcr login private images jobs')
page(1,'networking','Networking','Connect services',
  'Publish a port to reach a service from the host. Other services in your project can use its name and internal port.',
  `<h2>Publish a TCP port</h2>${snippet(sample,'toml')}
  <p>The left port belongs to the host. The right port belongs to the service. To open <code>localhost:9000</code> instead, use <code>"9000:8080"</code>. Local publications bind to loopback.</p>
  <h2>Keep traffic private</h2><p>By default, native services share a private loopback network. They can reach one another by name and need distinct internal ports. A database used only by your app needs no host port.</p>
  <h2>Allow outbound access</h2><p>Add <code>egress = true</code> under the service that needs to go online. This gives every service in the project its own network namespace on a private bridge. Only the services with <code>egress = true</code> get an outbound IPv4 route and DNS. Compose enables outbound access on its default network. A service on a bridge should listen on <code>0.0.0.0</code> or its network interface.</p>`,'ports dns localhost bridge egress outbound aliases')
page(1,'volumes','Volumes','Keep your data',
  'Files in a service’s private writable layer disappear when Locker replaces that service or you run <code>locker down</code>. Use a named volume for data that should survive.',
  `<h2>Give Redis a volume</h2>${snippet(`[cache]
image = "redis:7-alpine"
command = ["redis-server", "--dir", "/data", "--appendonly", "yes"]
volumes = ["records:/data"]`,'toml')}
  <p>Locker mounts the project’s <code>records</code> volume at <code>/data</code>. Restart the project using the same name to reconnect the volume.</p>
  ${snippet('locker up\nlocker down\nlocker up')}
  <h2>Mount a local directory</h2><p>For local development, create a directory such as <code>public</code> beside your file. Mount it read-only with <code>volumes = ["./public:/srv:ro"]</code>. Changes in the directory appear directly in the service. This works on Windows and Linux. Locker on a Mac cannot mount a directory from your computer, so use a named volume or a build there.</p>
  <p>Keep backups separately. Removing the runtime guest can delete its volumes.</p>`,'persistent data bind mount storage redis')
page(1,'clusters','Clusters','Scale a service',
  'Run several replicas on one machine or use Desktop to place services across a native Locker cluster.',
  `<h2>Share one port</h2>${snippet(sample+'\nreplicas = 3\nrolling = true','toml')}
  <p>Run <code>locker up</code>, then <code>locker ps</code>. Change the count to four and run <code>locker preview</code> to see the scaling plan. Apply it with <code>locker up</code>.</p>
  <h2>Roll out changes</h2><p>Locker checks replacement workers before retiring old ones. Add a health check that tests application readiness. Leave enough capacity for both versions to overlap. Replicas accept read-only mounts. Keep shared writes in a separate service.</p>
  <h2 id="remotes">Across machines with Remotes</h2>
  <p>Use <a href="../desktop/#remotes">Locker Desktop ${desktopVersion}</a> and its bundled CLI on the operator machine. Enroll at least three Linux nodes with matching versions.</p>
  <p>For each machine, use a regular Linux account with a verified OpenSSH alias and batch login. Give every node a stable address reachable from the operator and all other nodes. Desktop can install the signed packages during enrollment. For manual setup, download the archive and signature for the machine’s processor.</p>
  ${[['x86_64','Linux x64'],['aarch64','Linux ARM64']].map(([cpu,label])=>{
    const url=`${repo}/releases/download/v${desktopVersion}/locker-node-${desktopVersion}-linux-${cpu}.tgz`
    return `<p><a href="${url}">${label} node archive</a> · <a href="${url}.sig">Signature</a></p>`
  }).join('')}
  <p><a href="../desktop/#verify">Verify each archive</a> before you unpack it. For a manual installation, check that <code>~/.local/bin/locker --version</code> matches Desktop.</p>
  <h2>Start a cluster</h2>
  <p>Choose <strong>Remotes → Create cluster</strong>. Select a trusted <code>locker.toml</code> with matching <code>[cluster.nodes]</code> and <code>[cluster.peers]</code> sections. Review the names, slots and addresses. Create the credentials and back up the private operator folder. To reconnect to an existing cluster, choose <strong>Import cluster</strong> and select <code>operator.locker-id</code>.</p>
  <p>Match each node to its SSH alias. Review the destinations, leave <strong>Install signed Locker packages where missing</strong> checked and choose <strong>Send tickets and start</strong>. Each machine gets its own ticket. Once the cluster has a leader and a majority, choose <strong>Deploy project</strong> and review the same file. Use <strong>Runtime → Start at boot</strong> for automatic startup or <strong>Start nodes</strong> with the original aliases for a manual restart.</p>
  <img class="remote-example" loading="lazy" src="../../assets/remotes.webp" width="2120" height="1272" alt="The Nodes view of a sample Locker cluster with three online voters and their assigned replicas.">
  <h2 id="runtime">Upgrade a cluster</h2>
  <p>Choose <strong>Runtime → Review upgrade</strong>. Check that every voter is online, storage is healthy and each service has ready replicas on at least two nodes. Use redundant ingress or <code>locker fleet forward</code>. Desktop does not upgrade a cluster while a service with a volume is deployed, so plan a maintenance window for that service.</p>
  <p>Desktop stages the signed packages, then restarts one voter at a time with the original leader last. It waits for readiness between nodes. If a step fails, it attempts to restore changed voters in reverse order while protecting quorum and the last ready replica.</p>
  <p>New voters drain active connections before restarting. The first upgrade from 0.2.9 cannot drain requests. Choose a quiet period for that switch. Direct node connections and terminals can disconnect. Back up persistent data before upgrading. <a href="../desktop/#runtime">Configure daily updates and startup</a>.</p>
  <h2>Check placement and health</h2>
  <p><strong>Nodes</strong> shows the elected leader, voting majority, placements and available resources. Select a machine to inspect its capacity and assigned replicas. If a connection drops, Desktop marks the last reading as disconnected and disables changes until it reconnects.</p>
  <h2 id="storage-verification">Storage verification during writes</h2>
  <p>Open <strong>Remotes</strong>, choose the cluster and select <strong>Storage</strong>. If a disk is slow, a spare node can save a write while the original owner catches up. Since 0.2.14, Locker checks delayed blocks as they arrive. A replica counts as verified only when it has all the data needed for the reported version.</p>
  <p>Voters older than 0.2.14 lack this check, so <a href="#runtime">upgrade every Linux voter</a>. If the count stays low, check the affected node’s connection and free space.</p>
  <p><strong>Storage</strong> compares verified copies with the number required. Check the writer, warm standbys, snapshots and free disk space. Use <strong>Check &amp; repair</strong> to scan all storage owners and repair damaged blocks from healthy copies. Select a node to follow repair progress. <a href="../desktop/#recovery">Schedule backups and restore a volume</a>.</p>
  <h2>Change the roster</h2>
  <p>After the first deployment, use <strong>Nodes → Add node</strong> to review and apply an invitation. Choose <strong>Start nodes</strong> to bring the new machine online. To remove a node, select its name and choose <strong>Preview removal</strong>. Check where its replicas will move. Keep at least three voters. Leave the view open while Desktop finishes cleanup. Copy roster changes into your local file before deploying it again.</p>
  <h2>Inspect a replica</h2>
  <p>Open <strong>Services → Replicas → Logs &amp; terminal</strong> on a ready replica. Filter the latest output or choose <strong>Terminal</strong> to open a shell inside the container. The image needs a shell. If the replica moves or loses contact with the majority, select a ready replica to reconnect.</p>
  <h2>Scale or update a cluster</h2>
  <p>In <strong>Services</strong>, choose <strong>Scale</strong> for a stateless service and enter the new count. Choose <strong>Preview placement</strong> to check which replicas will move, start or stop. Applying changes the live count. Edit <code>locker.toml</code> to keep it on the next deployment. Three kinds of service have no <strong>Scale</strong> button: an autoscaled service takes its bounds from the file, a global service runs once on each eligible node, and a volume writer stays at one replica.</p>
  <p>For later updates, choose <strong>Deploy project</strong>. Use a trusted <code>locker.toml</code> in a directory named for the enrolled project. The preview sends the resolved workload and its files to the leader. Review the placements and membership changes, then choose <strong>Apply changes</strong>.</p>
  <p>Follow <strong>Rollout</strong> until all replicas are ready. During an eligible update, <strong>Roll back</strong> restores the previous service revision. Volume writers can briefly restart and keep the latest data. Replaced containers lose their writable layers.</p>`,'remotes cluster nodes fleet operator failover replicated storage rollback load balancing rolling updates replicas scaling')
page(2,'manifest','locker.toml','The Locker file',
  'Each top-level service table names a process to run. Use an image or describe a build. Paths on your computer are relative to the project directory. Paths inside a container are absolute.',
  `${snippet(sample+'\nmemory_mb = 128\ncpus = 0.5\npids = 64\nrestart = "unless-stopped"','toml')}
  <h2>Service fields</h2><dl><dt>image / build</dt><dd>An image from Docker Hub or <a href="../compose/">another registry</a>, a Dockerfile context or a native <a href="../build/">build table</a>.</dd><dt>command / env</dt><dd>An array of process arguments and a table of environment strings. Native TOML strings are literal.</dd><dt>ports / volumes</dt><dd>Lists of host-to-service port mappings and volume-to-path mappings. Use <code>:ro</code> for a read-only mount.</dd><dt>after / wait_healthy / wait_completed</dt><dd>Start after named services, wait for them to pass their health checks, or wait for a job to finish with success.</dd><dt>memory_mb / cpus / pids</dt><dd>Per-replica memory in MiB, CPU budget and process limit.</dd><dt>replicas / rolling</dt><dd>Request 1–64 workers on one host. Enable rolling updates to check replacements first, even at one worker.</dd></dl>`,'manifest syntax configuration memory resource limits healthcheck restart')
page(2,'cli','CLI commands','CLI commands',
  'Run these commands in the directory containing your project file. Use a consistent project name across commands.',
  `<h2>Plan and launch</h2>${snippet('locker plan\nlocker preview\nlocker up')}
  <p>Read the offline plan, compare live services, then apply the changes. Add <code>--json</code> to plan or preview for scripting. Use <code>locker up --pull never</code> to require cached images.</p>
  <h2>Inspect and stop</h2>${snippet('locker ps\nlocker logs web\nlocker images\nlocker down')}
  <p>List project workers, read logs for the service called <code>web</code>, inspect cached images, or stop the project. Named volumes survive shutdown.</p>
  <h2>Choose a file and project</h2>${snippet('locker up -f compose.yaml -p demo\nlocker ps -p demo\nlocker down -p demo')}
  <p><code>-f</code> chooses an input file. Give it more than once to <a href="../compose/">lay Compose files over one another</a>. <code>-p</code> sets the project name. Use a different name for unrelated projects.</p>
  <h2>Manage the CLI</h2>${snippet('locker --version\nlocker update --check\nlocker update')}<p>See <a href="../installation/">installation and removal</a> for platform details.</p>`,'reference flags --help logs ps up down preview commands')
page(2,'examples','Examples','Example projects',
  'Try a complete project from the Locker repository. Each example on this page includes the files you need to run it locally.',
  `<h2>Run the welcome server</h2><p>With Git and Locker installed, start in an empty working directory.</p>
  ${snippet('git clone https://github.com/afj176/locker.git\ncd locker/examples/welcome\nlocker up')}
  <p>Visit <a href="http://localhost:8090/">localhost:8090</a>. Run <code>locker down</code> before moving on.</p>
  <h2>Explore the examples</h2><p>From the repository root, open one of these directories and run <code>locker up</code>. Many of the other directories under <code>examples</code> are cluster projects, which need enrolled Linux machines.</p>
  <dl>${[
    ['parcel','Parcel Desk','Compare a native file and a Compose file for the same service.'],
    ['crew','The Crew','Balance requests across three workers and try a rolling update.'],
    ['tagpress','Tag Press','Build a Python app from source with a native recipe.'],
    ['yard','Parcel Yard','Use Compose with Redis, networks, a bind mount and an environment file. The bind mount needs Windows or Linux.']
  ].map(([dir, title, desc]) => `<dt><a href="${repo}/tree/main/examples/${dir}">${title} ${icon('arrow-up-right')}</a></dt><dd>${desc} Open <code>examples/${dir}</code>.</dd>`).join('')}</dl>`,'tutorials demo welcome server examples')

page(3,'privacy','Privacy','Privacy',
  'Locker runs on your own machines. It has no accounts, no analytics and no ads. This page lists what leaves your device and why.',
  `<p>Last updated January 1, 2027. This page covers Locker Desktop, the <code>locker</code> command, Locker Remote for Android and iOS, and this website. Locker is published by Antonio Fernandes, the name on its signed installers.</p>
  <h2 id="collects">What Locker collects</h2>
  <p>Nothing. Locker sends no usage data, crash reports or identifiers to its publisher. Your projects, images, logs, volumes and settings stay on the machines where you run them.</p>
  <h2 id="connections">Connections Locker makes</h2>
  <p>Locker contacts other services only to do what you asked. Each one receives your IP address and the request, as any website does, and handles them under its own privacy policy.</p>
  <p><strong>Updates.</strong> With <strong>Daily updates</strong> on, Locker asks GitHub for the latest signed release once a day and downloads it from GitHub. Locker Desktop checks while it is open, and the <code>locker</code> command starts the check in the background when you run <code>up</code>, <code>ps</code>, <code>images</code> or <code>inspect</code>. Turn it off in <strong>Settings</strong> or with <code>locker update --auto off</code>. <code>locker update</code> checks whenever you run it. A copy from a Linux package never checks.</p>
  <p><strong>Images.</strong> Locker downloads the container images your project names from Docker Hub, or from the registry an image’s name starts with. A sign-in you give with <code>locker login</code> stays on your machine and goes only to that registry and the sign-in service it names.</p>
  <p><strong>Setup.</strong> On Windows, setup can download the WebView2 runtime from Microsoft, and if WSL2 is off it asks Windows to turn it on, which Windows downloads from Microsoft. On a Mac, setup downloads Lima from GitHub and, the first time, a Debian system image from debian.org.</p>
  <p><strong>Remotes and clusters.</strong> Locker connects straight to the machines you add, over SSH or the cluster’s own encrypted connection. No Locker service sits in between.</p>
  <p>The containers you run make whatever connections their own software makes.</p>
  <h2 id="remote">Locker Remote</h2>
  <p>The app keeps the machines you save, with their name, address, port and account, and one key it creates to sign in to them. Both stay in the app’s private storage on your phone and are left out of cloud and computer backups. If you type a machine’s password to set up the key, the app uses it once and does not store it.</p>
  <p>The app connects only to the machines you add, directly over SSH, and asks for network access for that alone. It has no ads, no analytics and no tracking code.</p>
  <h2 id="website">This website</h2>
  <p>locker.wiki sets no cookies and loads no analytics, ads or scripts from other sites. Search runs in your browser. GitHub hosts the site and the downloads, so GitHub receives your IP address when you visit or download, under the <a href="https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement">GitHub Privacy Statement${icon('arrow-up-right')}</a>. If you install Locker from a store, such as the Microsoft Store, winget, Google Play or the App Store, that store handles the install under its own privacy policy.</p>
  <h2 id="changes">Changes and contact</h2>
  <p>If any of this changes, this page and its date change with it. Send questions to the ${issues}. See also the <a href="../terms/">terms of use</a>.</p>`,
  'privacy policy data collection telemetry analytics cookies tracking personal information')
page(3,'terms','Terms','Terms of use',
  'The agreement for using Locker Desktop, the <code>locker</code> command, Locker Remote and this website.',
  `<p>Last updated December 26, 2026. By installing or using Locker you agree to these terms. Locker is published by Antonio Fernandes.</p>
  <h2 id="use">Using Locker</h2>
  <p>Locker is open source under the ${source('LICENSE','MIT License')}. You can use, copy, change and share it for free, at home or at work, as long as the copyright notice stays with every copy.</p>
  <p>Locker includes open-source software under its own licenses, listed in the ${source('docs/third-party.md','third-party notices')}. Container images you run belong to their publishers and come with their own terms.</p>
  <h2 id="yours">Your side</h2>
  <p>You are responsible for the machines you run Locker on, the containers you run, and your data and backups. Use Locker only on machines you own or are allowed to manage, and within the law.</p>
  <h2 id="updates">Updates</h2>
  <p>Locker can update itself with signed releases, which you can turn off. Features can change or be removed between versions.</p>
  <h2 id="warranty">No warranty</h2>
  <p>Locker is provided as is, without warranty of any kind. To the extent the law allows, the publisher is not liable for lost data, downtime or other damage from using it. Nothing here limits rights the law does not let you give up.</p>
  <h2 id="stores">App stores</h2>
  <p>If you install Locker from the Microsoft Store, Google Play or the App Store, that store’s terms also apply. Where they conflict with these, the store’s terms come first.</p>
  <h2 id="changes">Changes and contact</h2>
  <p>These terms can change. The date at the top shows the current version, and using Locker after a change means you accept it. Send questions to the ${issues}. See also the <a href="../privacy/">privacy page</a>.</p>`,
  'terms of service conditions license warranty liability legal agreement eula')

export { pages, group, remotePage }
