
// S6: navigator.language consistency with timezone/locale.
try{
  var _lang='__LOCALE__';
  var _lbase='__LOCALE_BASE__';
  var _langs=Object.freeze(_lbase&&_lbase!==_lang?['__LOCALE__','__LOCALE_BASE__']:['__LOCALE__']);
  _defGet(Navigator.prototype,'language',_ogs(Navigator.prototype,'language'),function(th,a,og){og.apply(th,a);return _lang;});
  _defGet(Navigator.prototype,'languages',_ogs(Navigator.prototype,'languages'),function(th,a,og){og.apply(th,a);return _langs;});
}catch(e){}

