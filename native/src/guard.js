function(page) {
  // Only a boolean crosses the CDP boundary.
  if (location.href!==page || document.readyState==='loading' || !document.body) return false;
  if(document.querySelector('iframe,frame,input[type=password],[autocomplete*="one-time-code" i],[autocomplete^="cc-" i],[id*="captcha" i],[name*="captcha" i],[data-automation="prohibited"],[data-nexus-handoff]')) return false;
  return !/captcha|one.time (?:pass|code)|verify (?:your|you are)|additional authentication|two.factor|confirm payment|session (?:has )?expired|sign in again|account (?:warning|restricted|locked|suspended)|unusual activity|too many requests|rate limit|access denied|(?:automation|automated access|bots?) (?:is |are )?(?:not (?:allowed|permitted)|restricted|prohibited)/i.test(document.body.innerText);
}
