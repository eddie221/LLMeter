// Contents, search and copy buttons, all built from the headings in the page: a new section needs no change here.
const doc = document.querySelector('.doc');
const toc = document.querySelector('.toc');
const nav = toc.querySelector('nav');
const input = toc.querySelector('input');
const menu = document.querySelector('.menuBtn');
const words = doc.dataset; // in the page's language

document.documentElement.classList.add('js');
toc.hidden = menu.hidden = false;

// One entry per h2 and h3, with the text up to the next heading.
const entries = [...doc.querySelectorAll('section')].flatMap(section => {
  const list = [];
  for (const el of section.children) {
    if (/^H[23]$/.test(el.tagName)) list.push({ el, id: el.tagName === 'H2' ? section.id : el.id, section, title: el.textContent, text: '' });
    else list.at(-1).text += ` ${el.textContent}`;
  }
  return list;
});

let current = entries[0];
function link({ id, title, section }, className = '') {
  const a = document.createElement('a');
  a.href = `#${id}`;
  a.className = className;
  a.textContent = title;
  if (id === current.id) a.setAttribute('aria-current', 'true');
  return a;
}

function render() {
  const terms = input.value.toLowerCase().split(/\s+/).filter(Boolean);
  const nodes = [];
  if (terms.length) {
    const inTitle = e => terms.every(t => e.title.toLowerCase().includes(t));
    const found = entries
      .filter(e => terms.every(t => `${e.title} ${e.text}`.toLowerCase().includes(t)))
      .sort((a, b) => inTitle(b) - inTitle(a));
    for (const e of found) {
      const a = link(e);
      if (e.el.tagName === 'H3') a.append(Object.assign(document.createElement('small'), { textContent: e.section.querySelector('h2').textContent }));
      nodes.push(a);
    }
    nodes.unshift(Object.assign(document.createElement('p'), { textContent: found.length ? words.found.replace('{n}', found.length) : words.none }));
  } else {
    for (const e of entries) {
      if (e.el.tagName === 'H2') {
        if (e.section.dataset.group) nodes.push(Object.assign(document.createElement('p'), { textContent: e.section.dataset.group }));
        nodes.push(link(e));
      } else if (e.section === current.section) nodes.push(link(e, 'sub'));
    }
  }
  nav.replaceChildren(...nodes);
}

const toggle = open => {
  toc.classList.toggle('open', open);
  menu.setAttribute('aria-expanded', open);
};
menu.addEventListener('click', () => toggle(!toc.classList.contains('open')));
nav.addEventListener('click', event => { if (event.target.closest('a')) toggle(false); });
document.addEventListener('keydown', event => {
  if (event.key !== 'Escape' || !toc.classList.contains('open')) return;
  toggle(false);
  menu.focus();
});
input.addEventListener('input', render);
input.addEventListener('keydown', event => {
  if (event.key === 'Enter' && input.value.trim()) nav.querySelector('a')?.click();
});

// The current entry is the last heading above the upper part of the window.
function follow() {
  const next = entries.findLast(e => e.el.getBoundingClientRect().top < 140) ?? entries[0];
  if (next === current) return;
  current = next;
  if (!input.value.trim()) render();
}
addEventListener('scroll', follow, { passive: true });
follow();
render();

for (const pre of doc.querySelectorAll('pre')) {
  const box = document.createElement('div');
  box.className = 'code';
  pre.replaceWith(box);
  const button = document.createElement('button');
  button.type = 'button';
  button.textContent = words.copy;
  button.addEventListener('click', async () => {
    try { await navigator.clipboard.writeText(pre.textContent); } catch { return; }
    button.textContent = words.copied;
    setTimeout(() => { button.textContent = words.copy; }, 1500);
  });
  box.append(pre, button);
}
// The copy buttons and late fonts can move the section that the address points to.
if (location.hash) document.getElementById(location.hash.slice(1))?.scrollIntoView();

// Keep the place when the language changes; the ids are the same in both. Only a click is remembered.
document.querySelector('.lang[data-lang]').addEventListener('click', event => {
  event.currentTarget.hash = current.id;
  try { localStorage.setItem('llmeter.site.lang', event.currentTarget.dataset.lang); } catch { /* storage unavailable */ }
});
