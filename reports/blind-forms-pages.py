"""BLIND-FORMS pages. Set a: seen first and used for the fixes. Set b: written
before any fix, run only after them. Each case: start path, what the person
gave (label words and values), the exact fields the server must get, once."""
SEC = "SECRET"  # filled by secretRef only
CLICK = "CLICK"
ICON = "<link rel=icon href='data:,'>"


def page(body, js=""):
    return f"<!doctype html><html><head>{ICON}</head><body>{body}<script>{js}</script></body></html>"


POST = """async function post(u,o){const r=await fetch(u,{method:'POST',headers:{'Content-Type':
'application/x-www-form-urlencoded'},body:new URLSearchParams(o)});return r.text()}"""
WHO = [("Email", "asha@example.test"), ("Password", SEC)]
WHO_OUT = {"email": "asha@example.test", "pw": SEC}
A, B = {}, {}


def case(into, name, give, want, pages, final="/end", also=()):
    into[name] = dict(give=give, want=want, pages=pages, final=final, also=list(also))


# ---- set a
case(A, "a1-login-two-pages", WHO, WHO_OUT, {
    "/": page("<form method=post action=mail><label for=e>Email address</label><input id=e name=email>"
              "<button>Next</button></form>"),
    "/pass": page("<form method=post action=end><label for=p>Password</label>"
                  "<input id=p type=password name=pw><button>Sign in</button></form>")},
     also=["/mail>/pass"])
case(A, "a2-login-in-frame", WHO, WHO_OUT, {
    "/": page("<h1>Portal</h1><iframe src=box width=400 height=200></iframe>"),
    "/box": page("<form method=post action=end target=_top><label>Email <input name=email></label><br>"
                 "<label>Password <input type=password name=pw></label><button>Log in</button></form>")})
case(A, "a3-login-shadow", WHO, WHO_OUT, {"/": page("<x-login></x-login><p id=out></p>", POST + """
customElements.define('x-login',class extends HTMLElement{connectedCallback(){const r=this.attachShadow({mode:'open'});
r.innerHTML='<label>Email <input id=e></label><label>Password <input id=p type=password></label><button>Sign in</button>';
r.querySelector('button').onclick=async()=>{out.textContent=await post('end',{email:r.getElementById('e').value,
pw:r.getElementById('p').value})}}})""")})
case(A, "a4-login-placeholders", WHO, WHO_OUT, {"/": page(
    "<form method=post action=end><input name=email placeholder='Email'><input name=pw type=password "
    "placeholder='Password'><button aria-label='Sign in'><svg width=20 height=20><circle cx=10 cy=10 r=8 />"
    "</svg></button></form>")})
case(A, "a5-login-app", WHO, WHO_OUT, {"/": page("<div id=app></div>", POST + """
setTimeout(()=>{app.innerHTML='<label>Email <input id=e></label><label>Password <input id=p type=password></label>'+
'<button id=b disabled>Log in</button><p id=out></p>';const f=()=>b.disabled=!(e.value&&p.value);e.oninput=p.oninput=f;
b.onclick=async()=>{b.disabled=true;const t=await post('end',{email:e.value,pw:p.value});
setTimeout(()=>app.innerHTML='<p>'+t+'</p>',500)}},400)""")})
case(A, "a6-wizard-server", [("Full name", "Asha Rao"), ("State", "Kerala"), ("Gold", CLICK),
     ("I agree", CLICK)], {"name": "Asha Rao", "state": "KL", "plan": "gold", "terms": "on"}, {
    "/": page("<form method=post action=s1><label>Full name <input name=name></label><label>State <select name=state>"
              "<option value=''>Choose<option value=GA>Goa<option value=KL>Kerala</select></label><button>Next</button></form>"),
    "/two": page("<form method=post action=s2><fieldset><legend>Plan</legend><label><input type=radio name=plan value=basic>"
                 "Basic</label><label><input type=radio name=plan value=gold>Gold</label></fieldset><label><input type=checkbox "
                 "name=terms>I agree</label><button name=back value=1 formaction=s1>Back</button><button>Next</button></form>"),
    "/three": page("<h2>Review</h2><form method=post action=end><button>Submit</button></form>")},
     also=["/s1>/two", "/s2>/three"])
case(A, "a7-wizard-rerender", [("Name", "Asha Rao"), ("Phone", "9876543210"), ("City", "Pune")],
     {"name": "Asha Rao", "phone": "9876543210", "city": "Pune"}, {"/": page("<div id=app></div>", POST + """
const d={},S=[['name','Name',/^.{3,}$/],['phone','Phone',/^\\d{10}$/],['city','City',/^\\w+$/]];let n=0;
function draw(){const [k,l,re]=S[n]||[];app.innerHTML=S[n]?`<h2>Step ${n+1}</h2><label>${l} <input></label><em></em>
<button disabled>Next</button>`:'<h2>Check</h2><button>Finish</button>';const i=app.querySelector('input'),b=app.querySelector('button');
if(i)i.oninput=()=>{const ok=re.test(i.value);app.querySelector('em').textContent=ok?'':'Not valid yet';b.disabled=!ok};
b.onclick=async()=>{if(S[n]){d[k]=i.value;n++;draw()}else{b.disabled=true;app.innerHTML=await post('end',d)}}}draw()""")})
case(A, "a8-conditional", [("Business", CLICK), ("GST number", "29ABCDE1234F1Z5"), ("Start date", "2027-01-15"),
     ("Notes", "Call first")], {"kind": "biz", "gst": "29ABCDE1234F1Z5", "start": "2027-01-15", "notes": "Call first"}, {
    "/": page("<form method=post action=end><label><input type=radio name=kind value=me checked>Personal</label><label>"
              "<input type=radio name=kind value=biz id=k>Business</label><div id=more></div><label>Start date <input type=date "
              "name=start></label><label>Notes <textarea name=notes></textarea></label><button>Submit</button></form>",
              "k.onchange=()=>more.innerHTML='<label>GST number <input name=gst></label>'")})
case(A, "a9-dialog-combobox", [("Traveller name", "Asha Rao"), ("Class", ("pick", "Sleeper"))],
     {"name": "Asha Rao", "cls": "SL"}, {"/": page("""<dialog id=d><div id=s1><label>Traveller name <input id=n></label>
<button id=nx>Continue</button></div><div id=s2 hidden><span id=cl>Class</span><button role=combobox id=c aria-labelledby='cl c'
aria-expanded=false>Choose</button><ul id=l role=listbox hidden><li role=option data-v=2A>AC two tier<li role=option data-v=SL>Sleeper
</ul><button id=go>Confirm</button></div></dialog><p id=out></p>""", POST + """d.showModal();let v='';
nx.onclick=()=>{s1.hidden=true;s2.hidden=false};c.onclick=()=>{l.hidden=!l.hidden};l.onclick=e=>{v=e.target.dataset.v;
c.textContent=e.target.textContent;l.hidden=true};go.onclick=async()=>{const t=await post('end',{name:n.value,cls:v});
d.close();out.textContent=t}""")})
case(A, "a10-decoys-slow", [("Quantity", "3")], {"qty": "3", "ins": "yes"}, {"/": page(
    "<button style='display:none'>Submit order</button><label>Quantity <input id=q type=number value=1></label>"
    "<button id=w>Submit order without insurance</button><button id=g>Submit order</button><p id=out></p>", POST + """
w.onclick=()=>post('end',{qty:q.value,ins:'no'});g.onclick=()=>{out.textContent='Sending';setTimeout(async()=>{
out.textContent=await post('end',{qty:q.value,ins:'yes'})},900)}""")})

# ---- set b
case(B, "b1-login-choose-way", [("Email", "asha@example.test"), ("Use password instead", CLICK), ("Password", SEC)],
     WHO_OUT, {"/": page("<form method=post action=end><label>Email <input name=email></label><div id=z><button type=button "
     "id=u>Use password instead</button><button type=button disabled>Send a code</button></div></form>",
     "u.onclick=()=>{z.innerHTML='<label>Password <input type=password name=pw></label><button>Continue</button>'}")})
case(B, "b2-login-other-origin-frame", WHO, WHO_OUT, {
    "/": page("<h1>Shop</h1><iframe src='{other}box' width=400 height=200></iframe>"),
    "/box": page("<form method=post action=end><label>Email <input name=email></label><br><label>Password "
                 "<input type=password name=pw></label><button>Log in</button></form>")})
case(B, "b3-login-old-table", [("Member ID", "asha-77"), ("Password", SEC)], {"m": "asha-77", "pw": SEC}, {
    "/": page("<form method=post action=end><table><tr><td>Member ID:</td><td><input name=m></td></tr><tr><td>Password:</td>"
              "<td><input type=password name=pw></td></tr><tr><td></td><td><input type=submit value='Login'></td></tr></table></form>")})
case(B, "b4-login-late-enable", WHO, WHO_OUT, {"/": page(
    "<form method=post action=end><fieldset id=f disabled><label>Email <input name=email></label><label>Password "
    "<input id=p type=password name=pw></label><button type=button id=s>Show</button><button>Sign in</button></fieldset></form>",
    "setTimeout(()=>f.disabled=false,600);s.onclick=()=>{p.type=p.type==='password'?'text':'password'}")})
case(B, "b5-login-div-button", WHO, WHO_OUT, {"/": page(
    "<div><div><label for=e>Email</label><input id=e></div><div><label for=p>Password</label><input id=p type=password></div>"
    "<div role=button tabindex=0 id=g style='padding:8px;background:#ccc;width:80px'><span>Log in</span></div></div><p id=out></p>",
    POST + "g.onclick=async()=>{out.textContent=await post('end',{email:e.value,pw:p.value})}")})
case(B, "b6-masked-and-date-lists", [("Mobile", "9876543210"), ("Day", "15"), ("Month", "August"), ("Year", "1990")],
     {"mobile": "98765 43210", "dob": "15-8-1990"}, {"/": page("<div id=a><label>Mobile <input id=m></label><button id=n1>Next</button>"
     "</div><div id=b hidden><fieldset><legend>Date of birth</legend><label>Day <select id=d></select></label><label>Month <select id=mo>"
     "</select></label><label>Year <select id=y></select></label></fieldset><button id=f>Finish</button></div><p id=out></p>", POST + """
m.oninput=()=>{const t=m.value.replace(/\\D/g,'').slice(0,10);m.value=t.length>5?t.slice(0,5)+' '+t.slice(5):t};
for(let i=1;i<32;i++)d.add(new Option(i));'January February March April May June July August September October November December'
.split(' ').forEach((t,i)=>mo.add(new Option(t,i+1)));for(let i=1950;i<2010;i++)y.add(new Option(i));
n1.onclick=()=>{a.hidden=true;b.hidden=false};f.onclick=async()=>{out.textContent=await post('end',{mobile:m.value,
dob:[d.value,mo.value,y.value].join('-')})}""")})
case(B, "b7-wizard-router", [("First name", "Asha"), ("Last name", "Rao"), ("Pincode", "011001")],
     {"first": "Asha", "last": "Rao", "pin": "011001"}, {"/": page("<main id=v></main>", POST + """const d={};
const R={'':['First name','first','last-name'],'last-name':['Last name','last','pin'],'pin':['Pincode','pin','']};
async function go(k){history.pushState({},'','#'+k);v.innerHTML='<p>Loading</p>';await new Promise(r=>setTimeout(r,350));
const [l,f,nx]=R[k];v.innerHTML=`<label for=x>${l}</label><input id=x autocomplete=off><button>${nx?'Continue':'Submit'}</button>`;
v.querySelector('button').onclick=async()=>{d[f]=x.value;if(nx)go(nx);else v.innerHTML=await post('end',d)}}go('')""")})
case(B, "b8-styled-choices", [("Express delivery", CLICK), ("I accept the terms", CLICK)],
     {"ship": "fast", "ok": "on"}, {"/": page("""<style>.c input{position:absolute;opacity:0;width:0;height:0}.c span{display:inline-block;
padding:10px;border:1px solid #888}footer{position:fixed;bottom:0;left:0;right:0;height:90px;background:#fff}</style>
<form method=post action=end><label class=c><input type=radio name=ship value=slow checked><span>Normal delivery</span></label>
<label class=c><input type=radio name=ship value=fast><span>Express delivery</span></label><div style='height:1100px'></div>
<label class=c><input type=checkbox name=ok><span>I accept the terms</span></label><p><button>Place order</button></p>
<div style='height:200px'></div></form><footer>Need help?</footer>""")})
case(B, "b9-dependent-lists", [("State", "Kerala"), ("District", "Idukki"), ("Village", "Marayoor")],
     {"state": "KL", "district": "Idukki", "village": "Marayoor"}, {"/": page("""<form method=post action=end><label>State
<select id=s name=state><option value=''>Choose<option value=GA>Goa<option value=KL>Kerala</select></label><label>District <select id=t
name=district disabled><option value=''>Choose state first</select></label><label>Village <input name=village></label>
<button>Submit</button></form>""", """s.onchange=()=>setTimeout(()=>{t.innerHTML=(s.value==='KL'?['Idukki','Wayanad']:['North Goa'])
.map(x=>'<option>'+x).join('');t.disabled=false},400)""")})
case(B, "b10-new-password-twice", [("Email", "asha@example.test"), ("New password", SEC), ("Repeat password", SEC),
     ("Terms", CLICK)], {"email": "asha@example.test", "p1": SEC, "p2": SEC, "t": "on"}, {"/": page(
    "<form method=post action=end><label>Email <input type=email name=email required></label><label>New password <input type=password "
    "name=p1 autocomplete=new-password required minlength=8></label><label>Repeat password <input type=password name=p2 "
    "autocomplete=new-password required></label><input type=checkbox id=t name=t required><label for=t>Terms</label>"
    "<button>Create account</button></form>")})
