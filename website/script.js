// The page meters itself: text you have scrolled past counts as input, the canned reply as output.
const $ = (s, root = document) => root.querySelector(s);
const $$ = (s, root = document) => [...root.querySelectorAll(s)];
const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
const fmt = n => n.toLocaleString('en-US');
// Same rule as token_estimate in src-tauri/src/auth.rs, except that no text is 0.
const tokens = text => Math.ceil([...text].length / 4);

const { sent: SENT, replied: REPLIED, text: REPLY } = $('.reply').dataset; // in the page's language

const rows = new Map(); // name -> { tokens, out }
let output = 0;

const odo = $('.odo');
const WHEELS = 6;
odo.innerHTML = Array.from({ length: WHEELS }, () =>
  `<span class="wheel"><span class="strip">${[...'0123456789'].map(d => `<i>${d}</i>`).join('')}</span></span>`).join('');
const strips = $$('.strip', odo);

function add(name, count, out = false) {
  const row = rows.get(name) ?? { tokens: 0, out };
  row.tokens += count;
  rows.set(name, row);
  if (out) output += count;
  render();
}

function render() {
  const total = [...rows.values()].reduce((sum, r) => sum + r.tokens, 0);
  [...String(total).padStart(WHEELS, '0')].forEach((d, i) => { strips[i].style.transform = `translateY(-${d * 10}%)`; });
  odo.setAttribute('aria-label', `${fmt(total)} tokens`);
  $('[data-in]').textContent = fmt(total - output);
  $('[data-out]').textContent = fmt(output);
  $$('[data-total]').forEach(el => { el.textContent = fmt(total); });

  const max = Math.max(1, ...[...rows.values()].map(r => r.tokens));
  $('#receipt tbody').replaceChildren(...[...rows].map(([name, r]) => {
    const tr = document.createElement('tr');
    tr.innerHTML = '<th scope="row"></th><td><span class="bar"></span></td><td></td>';
    tr.children[0].textContent = name;
    const bar = $('.bar', tr);
    bar.style.width = `${(r.tokens / max) * 100}%`;
    bar.classList.toggle('out', r.out);
    tr.children[2].textContent = fmt(r.tokens);
    return tr;
  }));
}

$$('.instrument, .mini, #receipt, [role=tablist]').forEach(el => { el.hidden = false; });
render();

const seen = new IntersectionObserver(entries => {
  for (const { isIntersecting, target } of entries) {
    if (!isIntersecting) continue;
    seen.unobserve(target);
    add(target.dataset.meter, tokens(target.textContent.replace(/\s+/g, ' ').trim()));
  }
}, { rootMargin: '0px 0px -35% 0px' });
$$('[data-meter]').forEach(el => seen.observe(el));

const flow = new IntersectionObserver(([entry]) => {
  if (!entry.isIntersecting) return;
  entry.target.classList.add('run');
  flow.disconnect();
}, { threshold: 0.6 });
flow.observe($('.flow'));

const prompt = $('#prompt');
const send = $('.try button');
const drafted = () => {
  const n = tokens(prompt.value.trim());
  $('[data-draft]').textContent = fmt(n);
  send.disabled = n === 0;
};
prompt.addEventListener('input', drafted);
drafted();

$('.try').addEventListener('submit', async event => {
  event.preventDefault();
  if (send.disabled) return;
  send.disabled = true;
  add(SENT, tokens(prompt.value.trim()));
  prompt.value = '';
  $('[data-draft]').textContent = '0';
  const reply = $('.reply');
  reply.textContent = '';
  if (calm) {
    reply.textContent = REPLY;
    add(REPLIED, tokens(REPLY), true);
  } else {
    // aria-hidden while it types, so that a screen reader hears the reply once.
    const typing = document.createElement('span');
    typing.setAttribute('aria-hidden', 'true');
    reply.append(typing);
    const chars = [...REPLY];
    for (let i = 0; i < chars.length; i += 4) {
      await new Promise(done => setTimeout(done, 70));
      typing.textContent += chars.slice(i, i + 4).join('');
      add(REPLIED, 1, true);
    }
    reply.textContent = REPLY;
  }
  drafted();
});
prompt.addEventListener('keydown', event => {
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    $('.try').requestSubmit();
  }
});

const tabs = $$('[role=tab]');
const pick = tab => tabs.forEach(t => {
  const on = t === tab;
  t.setAttribute('aria-selected', on);
  t.tabIndex = on ? 0 : -1;
  document.getElementById(t.getAttribute('aria-controls')).hidden = !on;
});
tabs.forEach((tab, i) => {
  tab.addEventListener('click', () => pick(tab));
  tab.addEventListener('keydown', event => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (!step) return;
    const next = tabs[(i + step + tabs.length) % tabs.length];
    pick(next);
    next.focus();
  });
});
pick(tabs[0]);

// Only a click is remembered; index.html reads it on the next visit.
$('.lang[data-lang]').addEventListener('click', event => {
  try { localStorage.setItem('llmeter.site.lang', event.currentTarget.dataset.lang); } catch { /* storage unavailable */ }
});
