const $ = selector => document.querySelector(selector)
const root = document.body.dataset.root
const menu = $('.menu')
const nav = document.getElementById(menu.getAttribute('aria-controls'))
function setMenu(open) {
  menu.setAttribute('aria-expanded', String(open))
  menu.firstElementChild.className = 'icon ' + (open ? 'i-x' : 'i-list')
  nav.classList.toggle('open', open)
}
menu.addEventListener('click', () => {
  const open = !nav.classList.contains('open')
  setMenu(open)
  if (open && nav.id === 'sidebar') nav.querySelector('a').focus()
})
document.addEventListener('click', e => {
  if (!nav.contains(e.target) && !menu.contains(e.target)) setMenu(false)
})
document.addEventListener('keydown', e => {
  if (e.key === 'Escape' && nav.classList.contains('open')) {
    setMenu(false)
    menu.focus()
  }
})
document.addEventListener('focusin', e => {
  if (!nav.contains(e.target) && !menu.contains(e.target)) setMenu(false)
})

for (const group of document.querySelectorAll('.switcher')) {
  const list = group.querySelector('.tabs')
  const tabs = [...list.querySelectorAll('a')]
  const panels = [...group.querySelectorAll('.panel')]
  list.setAttribute('role','tablist')
  function select(i) {
    tabs.forEach((tab,j) => {
      tab.setAttribute('aria-selected',String(i === j))
      tab.tabIndex = i === j ? 0 : -1
      panels[j].hidden = i !== j
    })
  }
  tabs.forEach((tab,i) => {
    tab.setAttribute('role','tab')
    tab.setAttribute('aria-controls',panels[i].id)
    panels[i].setAttribute('role','tabpanel')
    panels[i].setAttribute('aria-labelledby',tab.id)
    tab.addEventListener('click', e => {
      e.preventDefault()
      select(i)
      history.replaceState(null,'',tab.hash)
    })
    tab.addEventListener('keydown', e => {
      const to = {ArrowLeft:(i+tabs.length-1)%tabs.length, ArrowRight:(i+1)%tabs.length, Home:0, End:tabs.length-1, ' ':i}[e.key]
      if (to === undefined) return
      e.preventDefault()
      tabs[to].focus()
      tabs[to].click()
    })
  })
  const sync = () => select(Math.max(0, tabs.findIndex(tab => tab.hash === location.hash)))
  sync()
  window.addEventListener('hashchange',sync)
}

let timer
function announce(text) {
  $('#notice').textContent = text
  clearTimeout(timer)
  timer = setTimeout(()=> $('#notice').textContent = '',2500)
}
for (const button of document.querySelectorAll('.copy')) {
  button.addEventListener('click', async () => {
    const code = button.closest('.snippet')?.querySelector('code') ||
      button.closest('.compact').querySelector('.panel:not([hidden]) code')
    const clone = code.cloneNode(true)
    clone.querySelectorAll('.prompt').forEach(node => node.remove())
    try {
      await navigator.clipboard.writeText(clone.textContent)
      button.firstElementChild.className = 'icon i-check'
      announce('Copied to clipboard')
      setTimeout(()=> button.firstElementChild.className = 'icon i-copy-simple', 1650)
    } catch {
      const range = document.createRange()
      range.selectNodeContents(code)
      window.getSelection().removeAllRanges()
      window.getSelection().addRange(range)
      announce('Text selected. Use your copy shortcut.')
    }
  })
}

const dialog = $('dialog')
if (dialog) {
  const input = dialog.querySelector('input')
  const results = $('#results')
  let catalog
  function filter() {
    if (!catalog) return
    const terms = input.value.toLowerCase().trim().split(/\s+/)
    const hits = catalog.map(p => {
      const fields = [p.title.toLowerCase(),p.keywords,p.summary.toLowerCase(),p.content]
      const scores = terms.map(term => [9,5,3,1].find((score,i)=>fields[i].includes(term)))
      return {p,score:scores.every(Boolean) ? scores.reduce((a,b)=>a+b,0) : 0}
    }).filter(hit=>hit.score).sort((a,b)=>b.score-a.score)
    results.replaceChildren()
    if (!hits.length) results.textContent = 'No matches. Try “ports”, “install” or “Compose”.'
    for (const {p} of hits) {
      const link = document.createElement('a')
      link.href = root + p.path
      const label = document.createElement('strong')
      label.textContent = p.title
      link.append(label,p.summary)
      results.append(link)
    }
    results.scrollTop = 0
  }
  async function openSearch() {
    setMenu(false)
    dialog.showModal()
    input.value = ''
    input.focus()
    if (!catalog) {
      results.textContent = 'Loading the handbook…'
      try {
        const response = await fetch(root+'search.json')
        if (!response.ok) throw Error('Search unavailable')
        catalog = await response.json()
      } catch {
        results.textContent = 'Search could not load. Close this window and use the handbook menu.'
        return
      }
    }
    filter()
  }
  for (const button of document.querySelectorAll('.search')) button.addEventListener('click',openSearch)
  input.addEventListener('input',filter)
  dialog.addEventListener('click', e => {
    if (e.target === dialog) dialog.close()
  })
  dialog.querySelector('form').addEventListener('submit',e=>{
    if (e.submitter) return
    e.preventDefault()
    results.querySelector('a')?.click()
  })
  document.addEventListener('keydown', e => {
    if (!dialog.open && (e.key === '/' || ((e.ctrlKey || e.metaKey) && e.key === 'k'))) {
      e.preventDefault()
      openSearch()
    } else if (dialog.open && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault()
      const hits = [...results.querySelectorAll('a')]
      const i = hits.indexOf(document.activeElement)
      const j = i + (e.key === 'ArrowDown' ? 1 : -1)
      const next = hits[j] || input
      next.focus()
    } else if (dialog.open && e.key === 'Enter' && e.target === input) {
      e.preventDefault()
      results.querySelector('a')?.click()
    }
  })
}
document.documentElement.classList.add('interactive')
