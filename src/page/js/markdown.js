(function(){
var clipped = false, scanBound = false;
// Count Unicode scalars like artifact paging. Slicing UTF-16 at an arbitrary
// budget can cut an emoji in half, and plain text length misses link URLs.
function finish(s, budget, hint = 'raise budget= for more') {
  budget = Math.max(0, budget);
  if (s.length > budget) {
    let end = 0, count = 0;
    for (const ch of s) {
      if (count++ >= budget) { clipped = true; break; }
      end += ch.length;
    }
    s = s.slice(0, end);
  }
  if (clipped) s += '\n\n[truncated: '+budget+' character budget; '+hint+']';
  if (scanBound) s += '\n\n[partial scan: 25000 nodes; use scope= to narrow the read]';
  return s;
}
var __scoped=__SCOPE_FLAG__;
function txOf(n) {
  if (!n) return '';
  const rendered = n.innerText;
  return (typeof rendered === 'string' ? rendered : n.textContent || '').trim();
}
var __bodyTxt=null;
function bodyText() {
  if (__bodyTxt===null) __bodyTxt=document.body && (document.body.innerText || document.body.textContent) || '';
  return __bodyTxt;
}
var __isProd=(function() {
  // Reading the entire rendered body can force layout. Rule out ordinary
  // pages first using the same required heading and product markers.
  if (__scoped || !document.body) return false;
  const heading = document.querySelector('h1');
  if (!heading) return false;
  const cart = document.querySelector('#add-to-cart-button,#buy-now-button,[data-testid*="add-to-cart"],[data-testid*="buy-now"],button[name*="cart"],input[name*="cart"],#add-to-cart,#buy-now');
  if (!cart && !document.querySelector('meta[property="og:type"][content*="product" i],[itemtype*="schema.org/Product" i]')) return false;
  if (txOf(heading).length <= 5) return false;
  const text = bodyText();
  const price = /[$€£¥₹]\s?\d/;
  if (!price.test(text)) return false;
  const calls = text.match(/add to cart|buy now|add to basket|add to bag|in winkelwagen|au panier/gi);
  if ((!cart && !calls) || (calls && calls.length >= 3)) return false;
  const articles = document.querySelectorAll('article');
  if (articles.length >= 3) {
    let priced = 0;
    for (const article of articles) {
      if (price.test(article.textContent || '') && ++priced === 3) return false;
    }
  }
  return true;
})();
if(!__scoped&&__isProd){var h1=document.querySelector('h1');var title=h1?txOf(h1):document.title;var md='# '+title+'\n\n';var pe=document.querySelector('#priceblock_ourprice,#priceblock_dealprice,.a-price .a-offscreen,[data-testid*="price"],[class*="price"]:not([class*="was"]):not([class*="original"]):not([class*="save"]),[id*="price"]:not([id*="was"]):not([id*="original"])');var price=null;if(pe){var pm=txOf(pe).match(/[$€£¥₹]\s?\d[\d,]*(?:[.,]\d{1,2})?/);if(pm)price=pm[0];}if(!price){var pm2=bodyText().match(/[$€£¥₹]\s?\d[\d,]*(?:[.,]\d{1,2})?/);if(pm2)price=pm2[0];}if(price)md+='**Price:** '+price;var del=document.querySelector('del,s,[data-testid*="original"],[class*="was-price"],[class*="list-price"],[class*="original-price"]');if(del){var opm=txOf(del).match(/[$€£¥₹]\s?\d[\d,]*(?:[.,]\d{1,2})?/);if(opm)md+=' ~~'+opm[0]+'~~';}if(price)md+='\n';var re=document.querySelector('[aria-label*="star"],[aria-label*="rating"],[data-testid*="rating"],[class*="rating"],[class*="star"],[data-hook*="rating"]');if(re){var al=re.getAttribute('aria-label')||'';var rm=al.match(/(\d+\.?\d*)\s*out of\s*\d+/i)||al.match(/(\d+\.?\d*)/)||txOf(re).match(/(\d+\.?\d*)/);if(rm){md+='**Rating:** '+parseFloat(rm[1])+'/5';var rve=document.querySelector('#acrCustomerReviewText,[data-testid*="review-count"],[class*="review-count"],[data-hook*="review"]');if(rve){var rvm=txOf(rve).match(/(\d[\d,]*)/);if(rvm)md+=' ('+rvm[1]+' ratings)';}md+='\n';}}var bt=bodyText().toLowerCase();if(/in stock|in-store only/.test(bt))md+='**Availability:** In Stock\n';else if(/out of stock|currently unavailable/.test(bt))md+='**Availability:** Out of Stock\n';else{var ol=bt.match(/only\s+(\d+)\s+left/i);if(ol)md+='**Availability:** Only '+ol[1]+' left\n';}var sec=document.querySelector('#feature-bullets,#productOverview_feature_div,#detailBullets_feature_div,[data-feature-name="productDescription"],#productDescription,#aplus,.product-facts-details,[data-testid="featureBullets"]')||(h1||pe||document.body).closest('section,div,main,[role="main"]')||document.body;if(sec){var bullets=sec.querySelectorAll('li,[role="listitem"],span.a-list-item');var fs=[];for(var i=0;i<bullets.length;i++){var bt2=txOf(bullets[i]);if(bt2.length>10&&bt2.length<300&&fs.length<10&&!/add to cart|buy now|sign in|subscribe|follow|see more|show more/i.test(bt2))fs.push(bt2);}if(fs.length>0){md+='\n**Key Features:**\n';for(var j=0;j<fs.length;j++)md+='- '+fs[j]+'\n';}}var img=document.querySelector('#landingImage,#imgBlkFront,[data-testid*="product-image"],.product-image img,img[class*="product"]:not([src*="logo"]):not([src*="icon"]):not([src*="sprite"])');if(img&&img.src)md+='\n!['+(img.alt||'product')+']('+img.src+')\n';return finish(md,__BUDGET__);}var MAX=__BUDGET__;var SKIP=['SCRIPT','STYLE','NOSCRIPT','SVG','TEMPLATE','META','LINK','BUTTON','INPUT','SELECT','TEXTAREA'];var NOISE=['NAV','ASIDE'];var __isRedditPost=(function(){if(__scoped)return false;var h=(location.hostname||'').toLowerCase();if(h!=='reddit.com'&&!h.endsWith('.reddit.com'))return false;if(!location.href.includes('/comments/'))return false;var h1=document.querySelector('h1');return h1&&txOf(h1).length>5;})();
if(!__scoped&&__isRedditPost){var rh1=document.querySelector('h1');var rtitle=rh1?txOf(rh1):document.title;var rmd='# '+rtitle+'\n\n';var rsub=(location.href.match(/\/r\/([\w-]+)/)||[])[1];var rsp0=document.querySelector('shreddit-post');var rauthor=rsp0?rsp0.getAttribute('author'):null;if(!rauthor){var rau=(rsp0||document).querySelector('a[href*="/user/"]');rauthor=rau?(rau.href.match(/\/user\/([\w-]+)/)||[])[1]:null;}var rmeta=[];if(rsub)rmeta.push('**r/'+rsub+'**');if(rsp0){var rss0=rsp0.getAttribute('score');if(rss0)rmeta.push('**'+rss0+' points** (fuzzed)');var rcc0=rsp0.getAttribute('comment-count');if(rcc0)rmeta.push('**'+rcc0+' comments**');}if(rauthor&&!/^\[?(deleted|removed)\]?$/i.test(rauthor))rmeta.push('**u/'+rauthor+'**');if(rmeta.length)rmd+=rmeta.join(' | ')+'\n\n';var rmain=findMain(document);if(rmain){var rcb=Math.min(3000,__BUDGET__-rmd.length-100);var rc=finish(toMd(rmain,rcb),rcb,rcb===3000?'use extract=auto for comments':undefined);clipped=false;scanBound=false;if(rc.length>0)rmd+=rc;}return finish(rmd,__BUDGET__);}
var __isGithubRepo=(function(){if(__scoped||location.hostname!=='github.com')return false;var p=location.pathname.split('/').filter(Boolean);if(p.length<2)return false;if(['search','trending','explore','login','signup','settings','notifications','pulls','issues','orgs','features','marketplace','pricing','about','customer-stories','sessions','collections','topics','sponsors','new','dashboard','stars','pull','commit'].includes(p[0]))return false;if(p.length===2)return true;if(p.length>2&&['tree','blob'].includes(p[2]))return true;return false;})();
if(!__scoped&&__isGithubRepo){var gp=location.pathname.split('/').filter(Boolean);var gname=gp.length>=2?gp[0]+'/'+gp[1]:'Repository';var gmd='# '+gname+'\n\n';var gdesc=document.querySelector('p.f4,.f4.my-3,.BorderGrid-cell p,[data-pjax] p,[itemprop="about"]');if(!gdesc){var gog=document.querySelector('meta[property="og:description"]');if(gog&&(gog.content||'').trim().length>5)gdesc={innerText:gog.content.trim()};}if(!gdesc){var gdm=document.title.match(/:\s*(.+?)\s*·\s*GitHub/);if(gdm)gdesc={innerText:gdm[1]};}if(gdesc&&txOf(gdesc).length>5)gmd+='**Description:** '+txOf(gdesc)+'\n\n';var gsl=document.querySelector('#repo-stars-counter-star')||document.querySelector('a[href*="/stargazers"]');if(!gsl){var gsb=document.querySelector('button[aria-label*="star"],a[aria-label*="star"]');if(gsb){var gal=gsb.getAttribute('aria-label')||'';var gsm2=gal.match(/(\d[\d.,]*[KkMm]?)/);if(gsm2)gsl={innerText:gsm2[1]};}}var gfl=document.querySelector('#repo-network-counter')||document.querySelector('a[href*="/forks"]');var gstats=[];if(gsl){var gnm=txOf(gsl).match(/([0-9.,]+[KkMm]?)/);if(gnm)gstats.push('**Stars:** '+gnm[1]);}if(gfl){var gfn=txOf(gfl).match(/([0-9.,]+[KkMm]?)/);if(gfn)gstats.push('**Forks:** '+gfn[1]);}var glg=document.querySelector('[itemprop="programmingLanguage"]')||document.querySelector('a[href*="/search?l="]');if(glg){var glt=txOf(glg);if(glt&&glt.length<30)gstats.push('**Language:** '+glt);}if(gstats.length>0)gmd+=gstats.join(' | ')+'\n\n';var gtopics=document.querySelectorAll('a[href^="/topics/"],.topic-tag');if(gtopics.length>0){var gtl=[];for(var gi=0;gi<gtopics.length;gi++){var gt=txOf(gtopics[gi]).replace(/^#/,'');if(gt.length>1)gtl.push(gt);}if(gtl.length>0)gmd+='**Topics:** '+gtl.join(', ')+'\n\n';}var greadme=document.querySelector('article.markdown-body,#readme .markdown-body,.markdown-body');if(greadme){var gb=Math.min(4000,__BUDGET__-gmd.length-50);var grt=finish(toMd(greadme,gb),gb,gb===4000?'open the README for more':undefined);clipped=false;scanBound=false;if(grt.length>20)gmd+='## README\n\n'+grt;}return finish(gmd,__BUDGET__);}
function findMain(d){function lenOf(e){return ((e&&(e.textContent||e.innerText))||'').trim().length;}var m=d.querySelector('main,[role=\"main\"]');if(m&&lenOf(m)>200)return m;var arts=d.querySelectorAll('article');if(arts&&arts.length===1&&lenOf(arts[0])>200)return arts[0];if(arts&&arts.length>1){var big=[];for(var ai=0;ai<arts.length;ai++){if(lenOf(arts[ai])>200)big.push(arts[ai]);}if(big.length===1)return big[0];}var sels=['#content','.content','#main-content','.main-content','.post','.article','.entry-content','.post-body','.article-body','.story-body','#article-body'];for(var i=0;i<sels.length;i++){var el=d.querySelector(sels[i]);if(el&&lenOf(el)>200)return el;}var best=null,bs=0;var c=d.querySelectorAll('div,section,table');var lim=Math.min(c.length,400);for(var j=0;j<lim;j++){var el=c[j];var tl=lenOf(el);if(tl<200)continue;var l=el.querySelectorAll('a');var lt=0;for(var k=0;k<l.length&&k<80;k++)lt+=lenOf(l[k]);var sc=tl-lt*2;if(sc>bs){bs=sc;best=el;}}return best||d.body;}function isAd(n){if(n.tagName==='SHREDDIT-AD-POST'||n.tagName==='SHREDDIT-COMMENTS-PAGE-AD')return true;var cl=(typeof n.className==='string'?n.className:'').toLowerCase();var id=(n.id||'').toLowerCase();if(/dfp|advert|sponsored|ad-container|ad-wrapper|ad-slot|ad-banner|ad-feedback|adbanner|adsense|adblock|ad-label|ads-label|ads-container|mol-ads|promoted|adsbygoogle|google-ad|doubleclick|adfeedback/.test(cl))return true;if(/dfp|advert|sponsored|google_ads|doubleclick/.test(id))return true;if(n.hasAttribute('data-ad')||n.hasAttribute('data-ad-slot')||n.hasAttribute('data-ad-client')||n.hasAttribute('data-google-query-id'))return true;if(n.tagName==='INS'&&/adsbygoogle/.test(cl))return true;var al=(n.getAttribute('aria-label')||'').toLowerCase();if(/advertisement/.test(al))return true;return false;}function safeHref(n){var h=n.getAttribute&&n.getAttribute('href');if(h==null)return '';if(typeof n.href==='string')return n.href;try{return new URL(h,n.baseURI).href;}catch(e){return h||'';}}function toMd(root,max){
  // A scalar uses at most two UTF-16 units. Keep one extra to detect overflow.
  max = Math.max(0, max) * 2 + 1;
  var out='',len=0,visits=0;
  function add(s){
    if(len+s.length>max){clipped=true;s=s.slice(0,max-len);}
    out+=s;len+=s.length;
  }
  function sub(n,inArt) {
    function children(node) {
      const children=node.childNodes;
      for(let i=0;i<children.length;i++){
        if(scanBound)return;
        if(len>=max){clipped=true;return;}
        walk(children[i],false,inArt);
      }
    }
    children(n);
    if(n.shadowRoot)children(n.shadowRoot);
  }
  function walk(n,isRoot,inArt){if(len>=max){clipped=true;return;}if(++visits>25000){scanBound=true;return;}if(n.nodeType===3){var t=n.textContent.replace(/\s+/g,' ');if(t)add(t);return;}if(n.nodeType!==1)return;var tag=(n.tagName||'').toUpperCase();if(SKIP.indexOf(tag)>=0&&!isRoot)return;if(n.hidden)return;var win=n.ownerDocument&&n.ownerDocument.defaultView;var st=win?win.getComputedStyle(n):null;if(st&&(st.display==='none'||st.visibility==='hidden'||st.opacity==='0'))return;if(NOISE.indexOf(tag)>=0&&!isRoot)return;if((tag==='HEADER'||tag==='FOOTER')&&!isRoot&&!inArt)return;if(isAd(n))return;var nextArt=inArt||tag==='ARTICLE'||tag==='MAIN'||(n.getAttribute&&n.getAttribute('role')==='main');switch(tag){case 'H1':add('\n# '+txOf(n)+'\n\n');return;case 'H2':add('\n## '+txOf(n)+'\n\n');return;case 'H3':add('\n### '+txOf(n)+'\n\n');return;case 'H4':add('\n#### '+txOf(n)+'\n\n');return;case 'H5':add('\n##### '+txOf(n)+'\n\n');return;case 'H6':add('\n###### '+txOf(n)+'\n\n');return;case 'P':sub(n,nextArt);add('\n\n');return;case 'A':var tx=txOf(n);var hr=safeHref(n);if(tx&&hr&&hr!=='#'&&hr.indexOf('javascript:')!==0){if(tx===hr)add(tx);else add('['+tx+']('+hr+')');}else if(tx)add(tx);return;case 'LI':add('- ');sub(n,nextArt);add('\n');return;case 'UL':case 'OL':sub(n,nextArt);add('\n');return;case 'CODE':if(n.parentElement&&n.parentElement.tagName==='PRE')return;add('`'+(n.textContent||'')+'`');return;case 'PRE':add('\n```\n'+txOf(n)+'\n```\n\n');return;case 'BLOCKQUOTE':add('\n> '+txOf(n).replace(/\n/g,'\n> ')+'\n\n');return;case 'IMG':var al=n.alt||'';var sr=n.src||'';if(al)add('!['+al+']('+sr+')');return;case 'TABLE':if(n.querySelector('th,thead')){var rows=n.querySelectorAll('tr');if(rows.length>0&&rows.length<50){for(var i=0;i<rows.length;i++){var cells=rows[i].querySelectorAll('th,td');var row=[];for(var j=0;j<cells.length;j++)row.push(txOf(cells[j]).replace(/\|/g,'\\|'));add('| '+row.join(' | ')+' |\n');if(i===0)add('|'+row.map(function(){return'---';}).join('|')+'|\n');}add('\n\n');return;}}sub(n,nextArt);add('\n');return;case 'IFRAME':try{var fd=n.contentDocument;if(fd&&fd.body)walk(fd.body,false,false);}catch(e_if){}return;case 'BR':add('\n');return;case 'HR':add('\n---\n\n');return;case 'STRONG':case 'B':add('**');sub(n,nextArt);add('**');return;case 'EM':case 'I':add('*');sub(n,nextArt);add('*');return;case 'TR':case 'THEAD':case 'TBODY':case 'TFOOT':sub(n,nextArt);add('\n');return;case 'TD':case 'TH':sub(n,nextArt);add(' ');return;default:sub(n,nextArt);}}walk(root,true,root&&(root.tagName==='ARTICLE'||root.tagName==='MAIN'));return out.replace(/\n{3,}/g,'\n\n').trim();}var main=__SCOPE_MAIN__;
if(!main)return '';
return finish(toMd(main,MAX),MAX);
})()
