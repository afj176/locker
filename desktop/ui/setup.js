'use strict';
// Windows setup can install Locker Desktop before WSL2 is ready. Until the
// runtime exists, the local pages show what is left to do. Remotes still work.
let setup = null;
const setupViews = {
  wsl: {art:'plug-in', title:'Turn on WSL2 to finish',
    text:'Locker runs your containers in WSL2, a Windows feature that is off on this PC. Windows asks for administrator approval, and usually for a restart.',
    action:'Turn on WSL2', busy:'Turning on WSL2…'},
  restart: {art:'nap', title:'Restart Windows to finish',
    text:'WSL2 turns on when Windows restarts. Open Locker Desktop afterwards and it sets up the rest.',
    action:'I’ve already restarted', busy:'Checking WSL2…'},
  runtime: {art:'carry-container', title:'One step left',
    text:'Locker still has to unpack its private Linux runtime. It takes about a minute.',
    action:'Set up the runtime', busy:'Setting up the runtime…'},
};
const setupView = () => setupViews[setup] || setupViews.wsl;
const setupBlocks = () => !!setup && page !== 'remotes';
function renderSetup() {
  const view = setupView();
  $('#setup').innerHTML = `<img src="assets/pip-${view.art}.webp" alt=""><h2>${view.title}</h2><p>${view.text}</p>
    <button class="btn" data-act="finishsetup">${view.action}</button>
    <p class="note">Remote machines and clusters work in the meantime.</p>`;
}
async function finishSetup(token) {
  notice(setupView().busy);
  setup = (await request('finishsetup')).setup || null;
  if (token !== generation) return;
  if (!setup) return openProjects(token,'init');
  drawer();
  renderSetup();
}
