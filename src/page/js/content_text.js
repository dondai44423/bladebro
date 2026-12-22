(()=>{const d=document;if(!d||!d.body)return'';
const SKIP={SCRIPT:1,STYLE:1,NOSCRIPT:1,SVG:1,TEMPLATE:1,LINK:1,META:1};
const isAd=function(n){var cl=(typeof n.className==='string'?n.className:'').toLowerCase();var id=(n.id||'').toLowerCase();
if(/dfp|advert|sponsored|ad-container|ad-wrapper|ad-slot|ad-banner|ad-feedback|adbanner|adsense|adblock|ad-label|ads-label|ads-container|mol-ads|promoted|google_ads|doubleclick/.test(cl))return true;
if(/dfp|advert|sponsored|google_ads|doubleclick/.test(id))return true;
try{if(n.hasAttribute('data-ad')||n.hasAttribute('data-ad-slot')||n.hasAttribute('data-ad-client')||n.hasAttribute('data-google-query-id'))return true;}catch(_e0){}
if(n.tagName==='INS'&&/adsbygoogle/.test(cl))return true;
var al=(n.getAttribute&&(n.getAttribute('aria-label')||'').toLowerCase())||'';if(al.indexOf('advertisement')>=0)return true;
return false;};
const BLOCK={ADDRESS:1,ARTICLE:1,ASIDE:1,BLOCKQUOTE:1,BR:1,DD:1,DIV:1,DL:1,DT:1,FIELDSET:1,FIGCAPTION:1,FIGURE:1,FOOTER:1,FORM:1,H1:1,H2:1,H3:1,H4:1,H5:1,H6:1,HEADER:1,HR:1,LI:1,MAIN:1,NAV:1,OL:1,P:1,PRE:1,SECTION:1,TABLE:1,TD:1,TH:1,TR:1,UL:1};
const parts=[];let cost=0;const CAP=__BUDGET__*3+400;let visits=0,partial=false;const VMAX=20000;
const walk=function(n){if(cost>=CAP||visits>=VMAX){partial=true;return;}
if(n.nodeType===3){const t=n.textContent;if(t){parts.push(t);cost+=t.length;}return;}
if(n.nodeType!==1)return;
visits++;
const tag=n.tagName;
const utag=tag.toUpperCase();
// Inline SVG children carry lowercase tagNames (svg, style, title): an
// uppercase-only lookup leaked SVG CSS and <title> text into reads.
if(SKIP[utag])return;
if(n.hidden)return;
try{const win=n.ownerDocument&&n.ownerDocument.defaultView||window;const cs=win.getComputedStyle(n);if(cs.display==='none'||cs.visibility==='hidden'||cs.opacity==='0')return;}catch(_e1){}
if(isAd(n))return;
if(BLOCK[utag]){parts.push(' ');cost++;}
if(utag==='SELECT'){try{const ts=[];for(let i=0;i<n.options.length&&ts.length<12;i++){const o=n.options[i],v=(o.label||o.text||'').trim();if(v)ts.push(v);}if(ts.length){const extra=Math.max(0,n.options.length-ts.length);const s='['+ts.join(' | ')+(extra?' | +'+extra+' more':'')+'] ';parts.push(s);cost+=s.length;}}catch(_e2){}return;}
if(utag==='IFRAME'){try{const fd=n.contentDocument;if(fd&&fd.body)walk(fd.body);}catch(_e3){}return;}
const cs2=n.childNodes;for(let i=0;i<cs2.length&&!partial;i++)walk(cs2[i]);
const sr=n.shadowRoot;if(sr){const sc=sr.childNodes;for(let i=0;i<sc.length&&!partial;i++)walk(sc[i]);}
if(BLOCK[utag]){parts.push(' ');cost++;}
};
walk(d.body);
const t=parts.join('').replace(/\s+/g,' ').trim();
if(t.length>__BUDGET__){
  let end=0,count=0;
  for(const ch of t){
    if(count++>=__BUDGET__)return t.slice(0,end)+'\n[truncated: '+__BUDGET__+' character budget; raise budget= for more]';
    end+=ch.length;
  }
}
if(partial)return t+'\n[partial scan: '+VMAX+' elements or '+CAP+' text units]';
return t;})()
