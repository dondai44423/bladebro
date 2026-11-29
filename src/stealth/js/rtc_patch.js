
try{
if(typeof RTCPeerConnection!=='undefined'){
  var _origRTC=RTCPeerConnection.prototype;
  // Leaky = names a real address: srflx (STUN-reflexive = the egress IP) or
  // a raw-IP host candidate. mDNS `.local` host candidates are obfuscated
  // and pass; relay and prflx pass.
  function _leakyCand(c){if(!c)return false;if(c.indexOf('typ srflx')!==-1)return true;if(c.indexOf('typ host')!==-1&&c.indexOf('.local')===-1)return true;return false;}
  // Whole lines, terminator included: blanking only the text left empty SDP
  // lines, and Chrome's parser rejects those (setLocalDescription /
  // setRemoteDescription: "Failed to parse SessionDescription").
  // Preserve obfuscated `.local` mDNS host candidates; strip srflx, raw-IP
  // host lines, and sanitize real IPs in raddr / c=IN IP4 lines.
  function _filterSDP(sdp){
    if(!sdp)return sdp;
    return sdp
      .replace(/a=candidate:[^\r\n]*(?:\r\n|\n|$)/g,function(line){
        if(_leakyCand(line))return '';
        return line.replace(/\braddr\s+(?!0\.0\.0\.0\b|::\b)\S+/g,'raddr 0.0.0.0');
      })
      .replace(/(c=IN IP4 )(?!0\.0\.0\.0\b|127\.0\.0\.1\b)\d+\.\d+\.\d+\.\d+/g,'$10.0.0.0');
  }
  var _pThen=Promise.prototype.then;
  var _rtcChk=_ogs(_origRTC,'signalingState');
  var _oco=_origRTC.createOffer,_oca=_origRTC.createAnswer;
  function _wrapSdpPromise(th,a,og){
    var p=Reflect.apply(og,th,a);
    // Preserve native microtask rejection order on invalid receivers or
    // legacy callback invocations (non-Promise return).
    if(!p||typeof p.then!=='function')return p;
    if(_rtcChk){try{Reflect.apply(_rtcChk,th,[]);}catch(e){return p;}}
    return Reflect.apply(_pThen,p,[function(desc){
      if(desc&&desc.sdp){desc.sdp=_filterSDP(desc.sdp);}
      return desc;
    }]);
  }
  _defFn(_origRTC,'createOffer',_oco,_wrapSdpPromise);
  _defFn(_origRTC,'createAnswer',_oca,_wrapSdpPromise);
  // Filter localDescription / currentLocalDescription / pendingLocalDescription
  // getters too: gathered ICE candidates land here after setLocalDescription.
  ['localDescription','currentLocalDescription','pendingLocalDescription'].forEach(function(prop){
    var g=_ogs(_origRTC,prop);
    if(g)_defGet(_origRTC,prop,g,function(th,a,og){
      var d=Reflect.apply(og,th,a);
      if(!d||!d.sdp)return d;
      var filtered=_filterSDP(d.sdp);
      if(filtered===d.sdp)return d;
      try{return new RTCSessionDescription({type:d.type,sdp:filtered});}catch(e){return{type:d.type,sdp:filtered};}
    });
  });
  // addIceCandidate stays native: REMOTE candidates name the peer, not this
  // host, so dropping them hid nothing — it only skipped native validation
  // (no InvalidStateError before a remote description) and cut peers whose
  // only candidates are host ones (LAN peers, ICE-lite media servers reached
  // through the proxied relay).
  // Local candidate events — the page's own enumeration vector. Installed at
  // the native locations (EventTarget.prototype already owns add/removeEvent
  // Listener; proxy over the native keeps the descriptor shape and the
  // native-shaped toString) and scoped to RTCPeerConnection receivers.
  // One wrapper per page listener, reused on every add and looked up on
  // remove: the engine keys listeners on (type, callback, capture), so it must
  // see the SAME wrapper for the same fn — a fresh wrapper per add defeated the
  // native de-duplication (handler ran twice) and removeEventListener(fn)
  // removed nothing.
  var _icw=new WeakMap();
  function _isListener(l){return typeof l==='function'||(l&&typeof l==='object');}
  function _icRecv(th,a){return a.length>=2&&String(a[0])==='icecandidate'&&_isListener(a[1])&&typeof RTCPeerConnection!=='undefined'&&th instanceof RTCPeerConnection;}
  var _ael=EventTarget.prototype.addEventListener,_rel=EventTarget.prototype.removeEventListener;
  _defFn(EventTarget.prototype,'addEventListener',_ael,function(th,a,og){
    if(_icRecv(th,a)){
      var fn=a[1],wrap=_icw.get(fn);
      if(!wrap){
        wrap=typeof fn==='function'
          ? function(ev){if(ev&&ev.candidate&&_leakyCand(ev.candidate.candidate))return;return fn.apply(this,arguments);}
          : {handleEvent:function(ev){if(ev&&ev.candidate&&_leakyCand(ev.candidate.candidate))return;if(typeof fn.handleEvent==='function')return fn.handleEvent(ev);}};
        _icw.set(fn,wrap);
      }
      a=Array.prototype.slice.call(a);a[1]=wrap;
    }
    return og.apply(th,a);
  });
  _defFn(EventTarget.prototype,'removeEventListener',_rel,function(th,a,og){
    if(_icRecv(th,a)){var w=_icw.get(a[1]);if(w){a=Array.prototype.slice.call(a);a[1]=w;}}
    return og.apply(th,a);
  });
  // onicecandidate handler property (own accessor on the prototype, the
  // native location). The WeakMap keeps `pc.onicecandidate === fn` true for
  // whatever the page set. Delegate to native FIRST so invalid receivers throw
  // Illegal invocation without polluting _ocmap.
  try{
    var _ocd=Object.getOwnPropertyDescriptor(_origRTC,'onicecandidate');
    if(_ocd&&_ocd.get&&_ocd.set){
      var _ocmap=new WeakMap();
      var _ocget=function(th,a,og){var r=og.call(th);var f=_ocmap.get(th);return f!==undefined?f:r;};
      var _ocset=function(th,a,og){
        var fn=a[0];
        if(typeof fn!=='function'){
          var res=og.call(th,fn);
          _ocmap.delete(th);
          return res;
        }
        var res2=og.call(th,function(ev){if(ev&&ev.candidate&&_leakyCand(ev.candidate.candidate))return;return fn.call(this,ev);});
        _ocmap.set(th,fn);
        return res2;
      };
      Object.defineProperty(_origRTC,'onicecandidate',{configurable:true,enumerable:!!_ocd.enumerable,get:_mk(_ocd.get,_ocget),set:_mk(_ocd.set,_ocset)});
    }
  }catch(e){}
}
}catch(e){}

