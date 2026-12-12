var wi={LEFT:0,MIDDLE:1,RIGHT:2,ROTATE:0,DOLLY:1,PAN:2};var au=0,Jl=1,ou=2;var Tr=1,lu=2,Rs=3,Ei=0,Ve=1,pn=2,Gi=0,Ps=1,jl=2,Kl=3,Ql=4,cu=5;var Wi=100,hu=101,uu=102,du=103,fu=104,pu=200,mu=201,gu=202,_u=203,tc=204,ec=205,xu=206,vu=207,yu=208,bu=209,Su=210,Mu=211,wu=212,Eu=213,Au=214,wa=0,Ea=1,Aa=2,_s=3,Ta=4,Ca=5,Ra=6,Pa=7,no=0,Tu=1,Cu=2,Vn=0,nc=1,ic=2,sc=3,rc=4,ac=5,oc=6,Cr=7;var lc=300,$i=301,Is=302,io=303,so=304,Ia=1e3,Bn=1001,La=1002,Be=1003,Ru=1004;var Rr=1005;var en=1006,ro=1007;var si=1008;var on=1009,cc=1010,hc=1011,Ls=1012,ao=1013,Ln=1014,yn=1015,Dn=1016,oo=1017,lo=1018,Xi=1020,uc=35902,dc=35899,fc=1021,pc=1022,Nn=1023,ei=1026,ri=1027,co=1028,ho=1029,Ai=1030,uo=1031;var fo=1033,Pr=33776,Ir=33777,Lr=33778,Dr=33779,po=35840,mo=35841,go=35842,_o=35843,xo=36196,vo=37492,yo=37496,bo=37488,So=37489,Nr=37490,Mo=37491,wo=37808,Eo=37809,Ao=37810,To=37811,Co=37812,Ro=37813,Po=37814,Io=37815,Lo=37816,Do=37817,No=37818,Uo=37819,Fo=37820,Oo=37821,Bo=36492,ko=36494,zo=36495,Vo=36283,Ho=36284,Ur=36285,Go=36286;var Qs=2300,Da=2301,Sa=2302,zl=2303,Vl=2400,Hl=2401,Gl=2402;var Pu=3200;var Fr=0,Iu=1,ai="",hn="srgb",zi="srgb-linear",tr="linear",se="srgb";var Ma=7680;var Lu=519,Du=512,Nu=513,Uu=514,mc=515,Fu=516,Ou=517,gc=518,_c=519,xc=35044;var vc="300 es",_n=2e3,xs=2001;function Wf(i){for(let t=i.length-1;t>=0;--t)if(i[t]>=65535)return!0;return!1}function $f(i){return ArrayBuffer.isView(i)&&!(i instanceof DataView)}function er(i){return document.createElementNS("http://www.w3.org/1999/xhtml",i)}function Bu(){let i=er("canvas");return i.style.display="block",i}var Mh={},vs=null;function nr(...i){let t="THREE."+i.shift();vs?vs("log",t,...i):console.log(t,...i)}function ku(i){let t=i[0];if(typeof t=="string"&&t.startsWith("TSL:")){let e=i[1];e&&e.isStackTrace?i[0]+=" "+e.getLocation():i[1]='Stack trace not available. Enable "THREE.Node.captureStackTrace" to capture stack traces.'}return i}function Ut(...i){i=ku(i);let t="THREE."+i.shift();if(vs)vs("warn",t,...i);else{let e=i[0];e&&e.isStackTrace?console.warn(e.getError(t)):console.warn(t,...i)}}function zt(...i){i=ku(i);let t="THREE."+i.shift();if(vs)vs("error",t,...i);else{let e=i[0];e&&e.isStackTrace?console.error(e.getError(t)):console.error(t,...i)}}function Js(...i){let t=i.join(" ");t in Mh||(Mh[t]=!0,Ut(...i))}function zu(i,t,e){return new Promise(function(n,s){function r(){switch(i.clientWaitSync(t,i.SYNC_FLUSH_COMMANDS_BIT,0)){case i.WAIT_FAILED:s();break;case i.TIMEOUT_EXPIRED:setTimeout(r,e);break;default:n()}}setTimeout(r,e)})}var Vu={[wa]:wa,[Aa]:Ra,[Ta]:Ta,[_s]:Ca,[Ea]:Ea,[Ra]:Aa,[Pa]:Pa,[Ca]:_s},Rn=class{addEventListener(t,e){this._listeners===void 0&&(this._listeners={});let n=this._listeners;n[t]===void 0&&(n[t]=[]),n[t].indexOf(e)===-1&&n[t].push(e)}hasEventListener(t,e){let n=this._listeners;return n===void 0?!1:n[t]!==void 0&&n[t].indexOf(e)!==-1}removeEventListener(t,e){let n=this._listeners;if(n===void 0)return;let s=n[t];if(s!==void 0){let r=s.indexOf(e);r!==-1&&s.splice(r,1)}}dispatchEvent(t){let e=this._listeners;if(e===void 0)return;let n=e[t.type];if(n!==void 0){t.target=this;let s=n.slice(0);for(let r=0,a=s.length;r<a;r++)s[r].call(this,t);t.target=null}}},Ye=["00","01","02","03","04","05","06","07","08","09","0a","0b","0c","0d","0e","0f","10","11","12","13","14","15","16","17","18","19","1a","1b","1c","1d","1e","1f","20","21","22","23","24","25","26","27","28","29","2a","2b","2c","2d","2e","2f","30","31","32","33","34","35","36","37","38","39","3a","3b","3c","3d","3e","3f","40","41","42","43","44","45","46","47","48","49","4a","4b","4c","4d","4e","4f","50","51","52","53","54","55","56","57","58","59","5a","5b","5c","5d","5e","5f","60","61","62","63","64","65","66","67","68","69","6a","6b","6c","6d","6e","6f","70","71","72","73","74","75","76","77","78","79","7a","7b","7c","7d","7e","7f","80","81","82","83","84","85","86","87","88","89","8a","8b","8c","8d","8e","8f","90","91","92","93","94","95","96","97","98","99","9a","9b","9c","9d","9e","9f","a0","a1","a2","a3","a4","a5","a6","a7","a8","a9","aa","ab","ac","ad","ae","af","b0","b1","b2","b3","b4","b5","b6","b7","b8","b9","ba","bb","bc","bd","be","bf","c0","c1","c2","c3","c4","c5","c6","c7","c8","c9","ca","cb","cc","cd","ce","cf","d0","d1","d2","d3","d4","d5","d6","d7","d8","d9","da","db","dc","dd","de","df","e0","e1","e2","e3","e4","e5","e6","e7","e8","e9","ea","eb","ec","ed","ee","ef","f0","f1","f2","f3","f4","f5","f6","f7","f8","f9","fa","fb","fc","fd","fe","ff"],wh=1234567,js=Math.PI/180,ys=180/Math.PI;function Ti(){let i=Math.random()*4294967295|0,t=Math.random()*4294967295|0,e=Math.random()*4294967295|0,n=Math.random()*4294967295|0;return(Ye[i&255]+Ye[i>>8&255]+Ye[i>>16&255]+Ye[i>>24&255]+"-"+Ye[t&255]+Ye[t>>8&255]+"-"+Ye[t>>16&15|64]+Ye[t>>24&255]+"-"+Ye[e&63|128]+Ye[e>>8&255]+"-"+Ye[e>>16&255]+Ye[e>>24&255]+Ye[n&255]+Ye[n>>8&255]+Ye[n>>16&255]+Ye[n>>24&255]).toLowerCase()}function Wt(i,t,e){return Math.max(t,Math.min(e,i))}function yc(i,t){return(i%t+t)%t}function Xf(i,t,e,n,s){return n+(i-t)*(s-n)/(e-t)}function qf(i,t,e){return i!==t?(e-i)/(t-i):0}function Ks(i,t,e){return(1-e)*i+e*t}function Yf(i,t,e,n){return Ks(i,t,1-Math.exp(-e*n))}function Zf(i,t=1){return t-Math.abs(yc(i,t*2)-t)}function Jf(i,t,e){return i<=t?0:i>=e?1:(i=(i-t)/(e-t),i*i*(3-2*i))}function jf(i,t,e){return i<=t?0:i>=e?1:(i=(i-t)/(e-t),i*i*i*(i*(i*6-15)+10))}function Kf(i,t){return i+Math.floor(Math.random()*(t-i+1))}function Qf(i,t){return i+Math.random()*(t-i)}function tp(i){return i*(.5-Math.random())}function ep(i){i!==void 0&&(wh=i);let t=wh+=1831565813;return t=Math.imul(t^t>>>15,t|1),t^=t+Math.imul(t^t>>>7,t|61),((t^t>>>14)>>>0)/4294967296}function np(i){return i*js}function ip(i){return i*ys}function sp(i){return i>0&&Number.isInteger(i)&&2**Math.round(Math.log2(i))===i}function rp(i){return Math.pow(2,Math.ceil(Math.log(i)/Math.LN2))}function bc(i){return Math.pow(2,Math.floor(Math.log(i)/Math.LN2))}function ap(i,t,e,n,s){let r=Math.cos,a=Math.sin,o=r(e/2),l=a(e/2),c=r((t+n)/2),h=a((t+n)/2),d=r((t-n)/2),u=a((t-n)/2),m=r((n-t)/2),p=a((n-t)/2);switch(s){case"XYX":i.set(o*h,l*d,l*u,o*c);break;case"YZY":i.set(l*u,o*h,l*d,o*c);break;case"ZXZ":i.set(l*d,l*u,o*h,o*c);break;case"XZX":i.set(o*h,l*p,l*m,o*c);break;case"YXY":i.set(l*m,o*h,l*p,o*c);break;case"ZYZ":i.set(l*p,l*m,o*h,o*c);break;default:Ut("MathUtils: .setQuaternionFromProperEuler() encountered an unknown order: "+s)}}function Wo(i){switch(i.constructor){case Uint32Array:return 4294967295;case Uint16Array:return 65535;case Uint8Array:case Uint8ClampedArray:return 255;case Int32Array:return 2147483647;case Int16Array:return 32767;case Int8Array:return 127;default:return}}function Sc(i,t){if(t.constructor===Float32Array)return i;let e=Wo(t);if(e===void 0)throw new Error("THREE.MathUtils: Invalid component type.");return Math.max(i/e,-1)}function Mc(i,t){if(t.constructor===Float32Array)return i;let e=Wo(t);if(e===void 0)throw new Error("THREE.MathUtils: Invalid component type.");return Math.round(i*e)}var je={DEG2RAD:js,RAD2DEG:ys,generateUUID:Ti,clamp:Wt,euclideanModulo:yc,mapLinear:Xf,inverseLerp:qf,lerp:Ks,damp:Yf,pingpong:Zf,smoothstep:Jf,smootherstep:jf,randInt:Kf,randFloat:Qf,randFloatSpread:tp,seededRandom:ep,degToRad:np,radToDeg:ip,isPowerOfTwo:sp,ceilPowerOfTwo:rp,floorPowerOfTwo:bc,setQuaternionFromProperEuler:ap,normalize:Mc,denormalize:Sc},Ft=class{static{this.prototype.isVector2=!0}constructor(t=0,e=0){this.x=t,this.y=e}get width(){return this.x}set width(t){this.x=t}get height(){return this.y}set height(t){this.y=t}set(t,e){return this.x=t,this.y=e,this}setScalar(t){return this.x=t,this.y=t,this}setX(t){return this.x=t,this}setY(t){return this.y=t,this}setComponent(t,e){switch(t){case 0:this.x=e;break;case 1:this.y=e;break;default:throw new Error("THREE.Vector2: index is out of range: "+t)}return this}getComponent(t){switch(t){case 0:return this.x;case 1:return this.y;default:throw new Error("THREE.Vector2: index is out of range: "+t)}}clone(){return new this.constructor(this.x,this.y)}copy(t){return this.x=t.x,this.y=t.y,this}add(t){return this.x+=t.x,this.y+=t.y,this}addScalar(t){return this.x+=t,this.y+=t,this}addVectors(t,e){return this.x=t.x+e.x,this.y=t.y+e.y,this}addScaledVector(t,e){return this.x+=t.x*e,this.y+=t.y*e,this}sub(t){return this.x-=t.x,this.y-=t.y,this}subScalar(t){return this.x-=t,this.y-=t,this}subVectors(t,e){return this.x=t.x-e.x,this.y=t.y-e.y,this}multiply(t){return this.x*=t.x,this.y*=t.y,this}multiplyScalar(t){return this.x*=t,this.y*=t,this}divide(t){return this.x/=t.x,this.y/=t.y,this}divideScalar(t){return this.multiplyScalar(1/t)}applyMatrix3(t){let e=this.x,n=this.y,s=t.elements;return this.x=s[0]*e+s[3]*n+s[6],this.y=s[1]*e+s[4]*n+s[7],this}min(t){return this.x=Math.min(this.x,t.x),this.y=Math.min(this.y,t.y),this}max(t){return this.x=Math.max(this.x,t.x),this.y=Math.max(this.y,t.y),this}clamp(t,e){return this.x=Wt(this.x,t.x,e.x),this.y=Wt(this.y,t.y,e.y),this}clampScalar(t,e){return this.x=Wt(this.x,t,e),this.y=Wt(this.y,t,e),this}clampLength(t,e){let n=this.length();return this.divideScalar(n||1).multiplyScalar(Wt(n,t,e))}floor(){return this.x=Math.floor(this.x),this.y=Math.floor(this.y),this}ceil(){return this.x=Math.ceil(this.x),this.y=Math.ceil(this.y),this}round(){return this.x=Math.round(this.x),this.y=Math.round(this.y),this}roundToZero(){return this.x=Math.trunc(this.x),this.y=Math.trunc(this.y),this}negate(){return this.x=-this.x,this.y=-this.y,this}dot(t){return this.x*t.x+this.y*t.y}cross(t){return this.x*t.y-this.y*t.x}lengthSq(){return this.x*this.x+this.y*this.y}length(){return Math.sqrt(this.x*this.x+this.y*this.y)}manhattanLength(){return Math.abs(this.x)+Math.abs(this.y)}normalize(){return this.divideScalar(this.length()||1)}angle(){return Math.atan2(-this.y,-this.x)+Math.PI}angleTo(t){let e=Math.sqrt(this.lengthSq()*t.lengthSq());if(e===0)return Math.PI/2;let n=this.dot(t)/e;return Math.acos(Wt(n,-1,1))}distanceTo(t){return Math.sqrt(this.distanceToSquared(t))}distanceToSquared(t){let e=this.x-t.x,n=this.y-t.y;return e*e+n*n}manhattanDistanceTo(t){return Math.abs(this.x-t.x)+Math.abs(this.y-t.y)}setLength(t){return this.normalize().multiplyScalar(t)}lerp(t,e){return this.x+=(t.x-this.x)*e,this.y+=(t.y-this.y)*e,this}lerpVectors(t,e,n){return this.x=t.x+(e.x-t.x)*n,this.y=t.y+(e.y-t.y)*n,this}equals(t){return t.x===this.x&&t.y===this.y}fromArray(t,e=0){return this.x=t[e],this.y=t[e+1],this}toArray(t=[],e=0){return t[e]=this.x,t[e+1]=this.y,t}fromBufferAttribute(t,e){return this.x=t.getX(e),this.y=t.getY(e),this}rotateAround(t,e){let n=Math.cos(e),s=Math.sin(e),r=this.x-t.x,a=this.y-t.y;return this.x=r*n-a*s+t.x,this.y=r*s+a*n+t.y,this}random(){return this.x=Math.random(),this.y=Math.random(),this}*[Symbol.iterator](){yield this.x,yield this.y}},xn=class{constructor(t=0,e=0,n=0,s=1){this.isQuaternion=!0,this._x=t,this._y=e,this._z=n,this._w=s}static slerpFlat(t,e,n,s,r,a,o){let l=n[s+0],c=n[s+1],h=n[s+2],d=n[s+3],u=r[a+0],m=r[a+1],p=r[a+2],x=r[a+3];if(d!==x||l!==u||c!==m||h!==p){let f=l*u+c*m+h*p+d*x;f<0&&(u=-u,m=-m,p=-p,x=-x,f=-f);let _=1-o;if(f<.9995){let y=Math.acos(f),w=Math.sin(y);_=Math.sin(_*y)/w,o=Math.sin(o*y)/w,l=l*_+u*o,c=c*_+m*o,h=h*_+p*o,d=d*_+x*o}else{l=l*_+u*o,c=c*_+m*o,h=h*_+p*o,d=d*_+x*o;let y=1/Math.sqrt(l*l+c*c+h*h+d*d);l*=y,c*=y,h*=y,d*=y}}t[e]=l,t[e+1]=c,t[e+2]=h,t[e+3]=d}static multiplyQuaternionsFlat(t,e,n,s,r,a){let o=n[s],l=n[s+1],c=n[s+2],h=n[s+3],d=r[a],u=r[a+1],m=r[a+2],p=r[a+3];return t[e]=o*p+h*d+l*m-c*u,t[e+1]=l*p+h*u+c*d-o*m,t[e+2]=c*p+h*m+o*u-l*d,t[e+3]=h*p-o*d-l*u-c*m,t}get x(){return this._x}set x(t){this._x=t,this._onChangeCallback()}get y(){return this._y}set y(t){this._y=t,this._onChangeCallback()}get z(){return this._z}set z(t){this._z=t,this._onChangeCallback()}get w(){return this._w}set w(t){this._w=t,this._onChangeCallback()}set(t,e,n,s){return this._x=t,this._y=e,this._z=n,this._w=s,this._onChangeCallback(),this}clone(){return new this.constructor(this._x,this._y,this._z,this._w)}copy(t){return this._x=t.x,this._y=t.y,this._z=t.z,this._w=t.w,this._onChangeCallback(),this}setFromEuler(t,e=!0){let n=t._x,s=t._y,r=t._z,a=t._order,o=Math.cos,l=Math.sin,c=o(n/2),h=o(s/2),d=o(r/2),u=l(n/2),m=l(s/2),p=l(r/2);switch(a){case"XYZ":this._x=u*h*d+c*m*p,this._y=c*m*d-u*h*p,this._z=c*h*p+u*m*d,this._w=c*h*d-u*m*p;break;case"YXZ":this._x=u*h*d+c*m*p,this._y=c*m*d-u*h*p,this._z=c*h*p-u*m*d,this._w=c*h*d+u*m*p;break;case"ZXY":this._x=u*h*d-c*m*p,this._y=c*m*d+u*h*p,this._z=c*h*p+u*m*d,this._w=c*h*d-u*m*p;break;case"ZYX":this._x=u*h*d-c*m*p,this._y=c*m*d+u*h*p,this._z=c*h*p-u*m*d,this._w=c*h*d+u*m*p;break;case"YZX":this._x=u*h*d+c*m*p,this._y=c*m*d+u*h*p,this._z=c*h*p-u*m*d,this._w=c*h*d-u*m*p;break;case"XZY":this._x=u*h*d-c*m*p,this._y=c*m*d-u*h*p,this._z=c*h*p+u*m*d,this._w=c*h*d+u*m*p;break;default:Ut("Quaternion: .setFromEuler() encountered an unknown order: "+a)}return e===!0&&this._onChangeCallback(),this}setFromAxisAngle(t,e){let n=e/2,s=Math.sin(n);return this._x=t.x*s,this._y=t.y*s,this._z=t.z*s,this._w=Math.cos(n),this._onChangeCallback(),this}setFromRotationMatrix(t){let e=t.elements,n=e[0],s=e[4],r=e[8],a=e[1],o=e[5],l=e[9],c=e[2],h=e[6],d=e[10],u=n+o+d;if(u>0){let m=.5/Math.sqrt(u+1);this._w=.25/m,this._x=(h-l)*m,this._y=(r-c)*m,this._z=(a-s)*m}else if(n>o&&n>d){let m=2*Math.sqrt(1+n-o-d);this._w=(h-l)/m,this._x=.25*m,this._y=(s+a)/m,this._z=(r+c)/m}else if(o>d){let m=2*Math.sqrt(1+o-n-d);this._w=(r-c)/m,this._x=(s+a)/m,this._y=.25*m,this._z=(l+h)/m}else{let m=2*Math.sqrt(1+d-n-o);this._w=(a-s)/m,this._x=(r+c)/m,this._y=(l+h)/m,this._z=.25*m}return this._onChangeCallback(),this}setFromUnitVectors(t,e){let n=t.dot(e)+1;return n<1e-8?(n=0,Math.abs(t.x)>Math.abs(t.z)?(this._x=-t.y,this._y=t.x,this._z=0,this._w=n):(this._x=0,this._y=-t.z,this._z=t.y,this._w=n)):(this._x=t.y*e.z-t.z*e.y,this._y=t.z*e.x-t.x*e.z,this._z=t.x*e.y-t.y*e.x,this._w=n),this.normalize()}angleTo(t){return 2*Math.acos(Math.abs(Wt(this.dot(t),-1,1)))}rotateTowards(t,e){let n=this.angleTo(t);if(n===0)return this;let s=Math.min(1,e/n);return this.slerp(t,s),this}identity(){return this.set(0,0,0,1)}invert(){return this.conjugate()}conjugate(){return this._x*=-1,this._y*=-1,this._z*=-1,this._onChangeCallback(),this}dot(t){return this._x*t._x+this._y*t._y+this._z*t._z+this._w*t._w}lengthSq(){return this._x*this._x+this._y*this._y+this._z*this._z+this._w*this._w}length(){return Math.sqrt(this._x*this._x+this._y*this._y+this._z*this._z+this._w*this._w)}normalize(){let t=this.length();return t===0?(this._x=0,this._y=0,this._z=0,this._w=1):(t=1/t,this._x=this._x*t,this._y=this._y*t,this._z=this._z*t,this._w=this._w*t),this._onChangeCallback(),this}multiply(t){return this.multiplyQuaternions(this,t)}premultiply(t){return this.multiplyQuaternions(t,this)}multiplyQuaternions(t,e){let n=t._x,s=t._y,r=t._z,a=t._w,o=e._x,l=e._y,c=e._z,h=e._w;return this._x=n*h+a*o+s*c-r*l,this._y=s*h+a*l+r*o-n*c,this._z=r*h+a*c+n*l-s*o,this._w=a*h-n*o-s*l-r*c,this._onChangeCallback(),this}slerp(t,e){let n=t._x,s=t._y,r=t._z,a=t._w,o=this.dot(t);o<0&&(n=-n,s=-s,r=-r,a=-a,o=-o);let l=1-e;if(o<.9995){let c=Math.acos(o),h=Math.sin(c);l=Math.sin(l*c)/h,e=Math.sin(e*c)/h,this._x=this._x*l+n*e,this._y=this._y*l+s*e,this._z=this._z*l+r*e,this._w=this._w*l+a*e,this._onChangeCallback()}else this._x=this._x*l+n*e,this._y=this._y*l+s*e,this._z=this._z*l+r*e,this._w=this._w*l+a*e,this.normalize();return this}slerpQuaternions(t,e,n){return this.copy(t).slerp(e,n)}random(){let t=2*Math.PI*Math.random(),e=2*Math.PI*Math.random(),n=Math.random(),s=Math.sqrt(1-n),r=Math.sqrt(n);return this.set(s*Math.sin(t),s*Math.cos(t),r*Math.sin(e),r*Math.cos(e))}equals(t){return t._x===this._x&&t._y===this._y&&t._z===this._z&&t._w===this._w}fromArray(t,e=0){return this._x=t[e],this._y=t[e+1],this._z=t[e+2],this._w=t[e+3],this._onChangeCallback(),this}toArray(t=[],e=0){return t[e]=this._x,t[e+1]=this._y,t[e+2]=this._z,t[e+3]=this._w,t}fromBufferAttribute(t,e){return this._x=t.getX(e),this._y=t.getY(e),this._z=t.getZ(e),this._w=t.getW(e),this._onChangeCallback(),this}toJSON(){return this.toArray()}_onChange(t){return this._onChangeCallback=t,this}_onChangeCallback(){}*[Symbol.iterator](){yield this._x,yield this._y,yield this._z,yield this._w}},O=class{static{this.prototype.isVector3=!0}constructor(t=0,e=0,n=0){this.x=t,this.y=e,this.z=n}set(t,e,n){return n===void 0&&(n=this.z),this.x=t,this.y=e,this.z=n,this}setScalar(t){return this.x=t,this.y=t,this.z=t,this}setX(t){return this.x=t,this}setY(t){return this.y=t,this}setZ(t){return this.z=t,this}setComponent(t,e){switch(t){case 0:this.x=e;break;case 1:this.y=e;break;case 2:this.z=e;break;default:throw new Error("THREE.Vector3: index is out of range: "+t)}return this}getComponent(t){switch(t){case 0:return this.x;case 1:return this.y;case 2:return this.z;default:throw new Error("THREE.Vector3: index is out of range: "+t)}}clone(){return new this.constructor(this.x,this.y,this.z)}copy(t){return this.x=t.x,this.y=t.y,this.z=t.z,this}add(t){return this.x+=t.x,this.y+=t.y,this.z+=t.z,this}addScalar(t){return this.x+=t,this.y+=t,this.z+=t,this}addVectors(t,e){return this.x=t.x+e.x,this.y=t.y+e.y,this.z=t.z+e.z,this}addScaledVector(t,e){return this.x+=t.x*e,this.y+=t.y*e,this.z+=t.z*e,this}sub(t){return this.x-=t.x,this.y-=t.y,this.z-=t.z,this}subScalar(t){return this.x-=t,this.y-=t,this.z-=t,this}subVectors(t,e){return this.x=t.x-e.x,this.y=t.y-e.y,this.z=t.z-e.z,this}multiply(t){return this.x*=t.x,this.y*=t.y,this.z*=t.z,this}multiplyScalar(t){return this.x*=t,this.y*=t,this.z*=t,this}multiplyVectors(t,e){return this.x=t.x*e.x,this.y=t.y*e.y,this.z=t.z*e.z,this}applyEuler(t){return this.applyQuaternion(Eh.setFromEuler(t))}applyAxisAngle(t,e){return this.applyQuaternion(Eh.setFromAxisAngle(t,e))}applyMatrix3(t){let e=this.x,n=this.y,s=this.z,r=t.elements;return this.x=r[0]*e+r[3]*n+r[6]*s,this.y=r[1]*e+r[4]*n+r[7]*s,this.z=r[2]*e+r[5]*n+r[8]*s,this}applyNormalMatrix(t){return this.applyMatrix3(t).normalize()}applyMatrix4(t){let e=this.x,n=this.y,s=this.z,r=t.elements,a=1/(r[3]*e+r[7]*n+r[11]*s+r[15]);return this.x=(r[0]*e+r[4]*n+r[8]*s+r[12])*a,this.y=(r[1]*e+r[5]*n+r[9]*s+r[13])*a,this.z=(r[2]*e+r[6]*n+r[10]*s+r[14])*a,this}applyQuaternion(t){let e=this.x,n=this.y,s=this.z,r=t.x,a=t.y,o=t.z,l=t.w,c=2*(a*s-o*n),h=2*(o*e-r*s),d=2*(r*n-a*e);return this.x=e+l*c+a*d-o*h,this.y=n+l*h+o*c-r*d,this.z=s+l*d+r*h-a*c,this}project(t){return this.applyMatrix4(t.matrixWorldInverse).applyMatrix4(t.projectionMatrix)}unproject(t){return this.applyMatrix4(t.projectionMatrixInverse).applyMatrix4(t.matrixWorld)}transformDirection(t){let e=this.x,n=this.y,s=this.z,r=t.elements;return this.x=r[0]*e+r[4]*n+r[8]*s,this.y=r[1]*e+r[5]*n+r[9]*s,this.z=r[2]*e+r[6]*n+r[10]*s,this.normalize()}divide(t){return this.x/=t.x,this.y/=t.y,this.z/=t.z,this}divideScalar(t){return this.multiplyScalar(1/t)}min(t){return this.x=Math.min(this.x,t.x),this.y=Math.min(this.y,t.y),this.z=Math.min(this.z,t.z),this}max(t){return this.x=Math.max(this.x,t.x),this.y=Math.max(this.y,t.y),this.z=Math.max(this.z,t.z),this}clamp(t,e){return this.x=Wt(this.x,t.x,e.x),this.y=Wt(this.y,t.y,e.y),this.z=Wt(this.z,t.z,e.z),this}clampScalar(t,e){return this.x=Wt(this.x,t,e),this.y=Wt(this.y,t,e),this.z=Wt(this.z,t,e),this}clampLength(t,e){let n=this.length();return this.divideScalar(n||1).multiplyScalar(Wt(n,t,e))}floor(){return this.x=Math.floor(this.x),this.y=Math.floor(this.y),this.z=Math.floor(this.z),this}ceil(){return this.x=Math.ceil(this.x),this.y=Math.ceil(this.y),this.z=Math.ceil(this.z),this}round(){return this.x=Math.round(this.x),this.y=Math.round(this.y),this.z=Math.round(this.z),this}roundToZero(){return this.x=Math.trunc(this.x),this.y=Math.trunc(this.y),this.z=Math.trunc(this.z),this}negate(){return this.x=-this.x,this.y=-this.y,this.z=-this.z,this}dot(t){return this.x*t.x+this.y*t.y+this.z*t.z}lengthSq(){return this.x*this.x+this.y*this.y+this.z*this.z}length(){return Math.sqrt(this.x*this.x+this.y*this.y+this.z*this.z)}manhattanLength(){return Math.abs(this.x)+Math.abs(this.y)+Math.abs(this.z)}normalize(){return this.divideScalar(this.length()||1)}setLength(t){return this.normalize().multiplyScalar(t)}lerp(t,e){return this.x+=(t.x-this.x)*e,this.y+=(t.y-this.y)*e,this.z+=(t.z-this.z)*e,this}lerpVectors(t,e,n){return this.x=t.x+(e.x-t.x)*n,this.y=t.y+(e.y-t.y)*n,this.z=t.z+(e.z-t.z)*n,this}cross(t){return this.crossVectors(this,t)}crossVectors(t,e){let n=t.x,s=t.y,r=t.z,a=e.x,o=e.y,l=e.z;return this.x=s*l-r*o,this.y=r*a-n*l,this.z=n*o-s*a,this}projectOnVector(t){let e=t.lengthSq();if(e===0)return this.set(0,0,0);let n=t.dot(this)/e;return this.copy(t).multiplyScalar(n)}projectOnPlane(t){return xl.copy(this).projectOnVector(t),this.sub(xl)}reflect(t){return this.sub(xl.copy(t).multiplyScalar(2*this.dot(t)))}angleTo(t){let e=Math.sqrt(this.lengthSq()*t.lengthSq());if(e===0)return Math.PI/2;let n=this.dot(t)/e;return Math.acos(Wt(n,-1,1))}distanceTo(t){return Math.sqrt(this.distanceToSquared(t))}distanceToSquared(t){let e=this.x-t.x,n=this.y-t.y,s=this.z-t.z;return e*e+n*n+s*s}manhattanDistanceTo(t){return Math.abs(this.x-t.x)+Math.abs(this.y-t.y)+Math.abs(this.z-t.z)}setFromSpherical(t){return this.setFromSphericalCoords(t.radius,t.phi,t.theta)}setFromSphericalCoords(t,e,n){let s=Math.sin(e)*t;return this.x=s*Math.sin(n),this.y=Math.cos(e)*t,this.z=s*Math.cos(n),this}setFromCylindrical(t){return this.setFromCylindricalCoords(t.radius,t.theta,t.y)}setFromCylindricalCoords(t,e,n){return this.x=t*Math.sin(e),this.y=n,this.z=t*Math.cos(e),this}setFromMatrixPosition(t){let e=t.elements;return this.x=e[12],this.y=e[13],this.z=e[14],this}setFromMatrixScale(t){let e=this.setFromMatrixColumn(t,0).length(),n=this.setFromMatrixColumn(t,1).length(),s=this.setFromMatrixColumn(t,2).length();return this.x=e,this.y=n,this.z=s,this}setFromMatrixColumn(t,e){return this.fromArray(t.elements,e*4)}setFromMatrix3Column(t,e){return this.fromArray(t.elements,e*3)}setFromEuler(t){return this.x=t._x,this.y=t._y,this.z=t._z,this}setFromColor(t){return this.x=t.r,this.y=t.g,this.z=t.b,this}equals(t){return t.x===this.x&&t.y===this.y&&t.z===this.z}fromArray(t,e=0){return this.x=t[e],this.y=t[e+1],this.z=t[e+2],this}toArray(t=[],e=0){return t[e]=this.x,t[e+1]=this.y,t[e+2]=this.z,t}fromBufferAttribute(t,e){return this.x=t.getX(e),this.y=t.getY(e),this.z=t.getZ(e),this}random(){return this.x=Math.random(),this.y=Math.random(),this.z=Math.random(),this}randomDirection(){let t=Math.random()*Math.PI*2,e=Math.random()*2-1,n=Math.sqrt(1-e*e);return this.x=n*Math.cos(t),this.y=e,this.z=n*Math.sin(t),this}*[Symbol.iterator](){yield this.x,yield this.y,yield this.z}},xl=new O,Eh=new xn,Vt=class{static{this.prototype.isMatrix3=!0}constructor(t,e,n,s,r,a,o,l,c){this.elements=[1,0,0,0,1,0,0,0,1],t!==void 0&&this.set(t,e,n,s,r,a,o,l,c)}set(t,e,n,s,r,a,o,l,c){let h=this.elements;return h[0]=t,h[1]=s,h[2]=o,h[3]=e,h[4]=r,h[5]=l,h[6]=n,h[7]=a,h[8]=c,this}identity(){return this.set(1,0,0,0,1,0,0,0,1),this}copy(t){let e=this.elements,n=t.elements;return e[0]=n[0],e[1]=n[1],e[2]=n[2],e[3]=n[3],e[4]=n[4],e[5]=n[5],e[6]=n[6],e[7]=n[7],e[8]=n[8],this}extractBasis(t,e,n){return t.setFromMatrix3Column(this,0),e.setFromMatrix3Column(this,1),n.setFromMatrix3Column(this,2),this}setFromMatrix4(t){let e=t.elements;return this.set(e[0],e[4],e[8],e[1],e[5],e[9],e[2],e[6],e[10]),this}multiply(t){return this.multiplyMatrices(this,t)}premultiply(t){return this.multiplyMatrices(t,this)}multiplyMatrices(t,e){let n=t.elements,s=e.elements,r=this.elements,a=n[0],o=n[3],l=n[6],c=n[1],h=n[4],d=n[7],u=n[2],m=n[5],p=n[8],x=s[0],f=s[3],_=s[6],y=s[1],w=s[4],M=s[7],A=s[2],C=s[5],v=s[8];return r[0]=a*x+o*y+l*A,r[3]=a*f+o*w+l*C,r[6]=a*_+o*M+l*v,r[1]=c*x+h*y+d*A,r[4]=c*f+h*w+d*C,r[7]=c*_+h*M+d*v,r[2]=u*x+m*y+p*A,r[5]=u*f+m*w+p*C,r[8]=u*_+m*M+p*v,this}multiplyScalar(t){let e=this.elements;return e[0]*=t,e[3]*=t,e[6]*=t,e[1]*=t,e[4]*=t,e[7]*=t,e[2]*=t,e[5]*=t,e[8]*=t,this}determinant(){let t=this.elements,e=t[0],n=t[1],s=t[2],r=t[3],a=t[4],o=t[5],l=t[6],c=t[7],h=t[8];return e*a*h-e*o*c-n*r*h+n*o*l+s*r*c-s*a*l}invert(){let t=this.elements,e=t[0],n=t[1],s=t[2],r=t[3],a=t[4],o=t[5],l=t[6],c=t[7],h=t[8],d=h*a-o*c,u=o*l-h*r,m=c*r-a*l,p=e*d+n*u+s*m;if(p===0)return this.set(0,0,0,0,0,0,0,0,0);let x=1/p;return t[0]=d*x,t[1]=(s*c-h*n)*x,t[2]=(o*n-s*a)*x,t[3]=u*x,t[4]=(h*e-s*l)*x,t[5]=(s*r-o*e)*x,t[6]=m*x,t[7]=(n*l-c*e)*x,t[8]=(a*e-n*r)*x,this}transpose(){let t,e=this.elements;return t=e[1],e[1]=e[3],e[3]=t,t=e[2],e[2]=e[6],e[6]=t,t=e[5],e[5]=e[7],e[7]=t,this}getNormalMatrix(t){return this.setFromMatrix4(t).invert().transpose()}transposeIntoArray(t){let e=this.elements;return t[0]=e[0],t[1]=e[3],t[2]=e[6],t[3]=e[1],t[4]=e[4],t[5]=e[7],t[6]=e[2],t[7]=e[5],t[8]=e[8],this}setUvTransform(t,e,n,s,r,a,o){let l=Math.cos(r),c=Math.sin(r);return this.set(n*l,n*c,-n*(l*a+c*o)+a+t,-s*c,s*l,-s*(-c*a+l*o)+o+e,0,0,1),this}scale(t,e){return Js("Matrix3: .scale() is deprecated. Use .makeScale() instead."),this.premultiply(vl.makeScale(t,e)),this}rotate(t){return Js("Matrix3: .rotate() is deprecated. Use .makeRotation() instead."),this.premultiply(vl.makeRotation(-t)),this}translate(t,e){return Js("Matrix3: .translate() is deprecated. Use .makeTranslation() instead."),this.premultiply(vl.makeTranslation(t,e)),this}makeTranslation(t,e){return t.isVector2?this.set(1,0,t.x,0,1,t.y,0,0,1):this.set(1,0,t,0,1,e,0,0,1),this}makeRotation(t){let e=Math.cos(t),n=Math.sin(t);return this.set(e,-n,0,n,e,0,0,0,1),this}makeScale(t,e){return this.set(t,0,0,0,e,0,0,0,1),this}equals(t){let e=this.elements,n=t.elements;for(let s=0;s<9;s++)if(e[s]!==n[s])return!1;return!0}fromArray(t,e=0){for(let n=0;n<9;n++)this.elements[n]=t[n+e];return this}toArray(t=[],e=0){let n=this.elements;return t[e]=n[0],t[e+1]=n[1],t[e+2]=n[2],t[e+3]=n[3],t[e+4]=n[4],t[e+5]=n[5],t[e+6]=n[6],t[e+7]=n[7],t[e+8]=n[8],t}clone(){return new this.constructor().fromArray(this.elements)}},vl=new Vt,Ah=new Vt().set(.4123908,.3575843,.1804808,.212639,.7151687,.0721923,.0193308,.1191948,.9505322),Th=new Vt().set(3.2409699,-1.5373832,-.4986108,-.9692436,1.8759675,.0415551,.0556301,-.203977,1.0569715);function op(){let i={enabled:!0,workingColorSpace:zi,spaces:{},convert:function(s,r,a){return this.enabled===!1||r===a||!r||!a||(this.spaces[r].transfer===se&&(s.r=ti(s.r),s.g=ti(s.g),s.b=ti(s.b)),this.spaces[r].primaries!==this.spaces[a].primaries&&(s.applyMatrix3(this.spaces[r].toXYZ),s.applyMatrix3(this.spaces[a].fromXYZ)),this.spaces[a].transfer===se&&(s.r=gs(s.r),s.g=gs(s.g),s.b=gs(s.b))),s},workingToColorSpace:function(s,r){return this.convert(s,this.workingColorSpace,r)},colorSpaceToWorking:function(s,r){return this.convert(s,r,this.workingColorSpace)},getPrimaries:function(s){return this.spaces[s].primaries},getTransfer:function(s){return s===ai?tr:this.spaces[s].transfer},getToneMappingMode:function(s){return this.spaces[s].outputColorSpaceConfig.toneMappingMode||"standard"},getLuminanceCoefficients:function(s,r=this.workingColorSpace){return s.fromArray(this.spaces[r].luminanceCoefficients)},define:function(s){Object.assign(this.spaces,s)},_getMatrix:function(s,r,a){return s.copy(this.spaces[a].fromXYZ).multiply(this.spaces[r].toXYZ)},_getDrawingBufferColorSpace:function(s){return this.spaces[s].outputColorSpaceConfig.drawingBufferColorSpace},_getUnpackColorSpace:function(s=this.workingColorSpace){return this.spaces[s].workingColorSpaceConfig.unpackColorSpace}},t=[.64,.33,.3,.6,.15,.06],e=[.2126,.7152,.0722],n=[.3127,.329];return i.define({[zi]:{primaries:t,whitePoint:n,transfer:tr,toXYZ:Ah,fromXYZ:Th,luminanceCoefficients:e,workingColorSpaceConfig:{unpackColorSpace:hn},outputColorSpaceConfig:{drawingBufferColorSpace:hn}},[hn]:{primaries:t,whitePoint:n,transfer:se,toXYZ:Ah,fromXYZ:Th,luminanceCoefficients:e,outputColorSpaceConfig:{drawingBufferColorSpace:hn}}}),i}var Zt=op();function ti(i){return i<.04045?i*.0773993808:Math.pow(i*.9478672986+.0521327014,2.4)}function gs(i){return i<.0031308?i*12.92:1.055*Math.pow(i,.41666)-.055}var ts,Na=class{static getDataURL(t,e="image/png"){if(/^data:/i.test(t.src)||typeof HTMLCanvasElement>"u")return t.src;let n;if(t instanceof HTMLCanvasElement)n=t;else{ts===void 0&&(ts=er("canvas")),ts.width=t.width,ts.height=t.height;let s=ts.getContext("2d");t instanceof ImageData?s.putImageData(t,0,0):s.drawImage(t,0,0,t.width,t.height),n=ts}return n.toDataURL(e)}static sRGBToLinear(t){if(typeof HTMLImageElement<"u"&&t instanceof HTMLImageElement||typeof HTMLCanvasElement<"u"&&t instanceof HTMLCanvasElement||typeof ImageBitmap<"u"&&t instanceof ImageBitmap){let e=er("canvas");e.width=t.width,e.height=t.height;let n=e.getContext("2d");n.drawImage(t,0,0,t.width,t.height);let s=n.getImageData(0,0,t.width,t.height),r=s.data;for(let a=0;a<r.length;a++)r[a]=ti(r[a]/255)*255;return n.putImageData(s,0,0),e}else if(t.data){let e=t.data.slice(0);for(let n=0;n<e.length;n++)e instanceof Uint8Array||e instanceof Uint8ClampedArray?e[n]=Math.floor(ti(e[n]/255)*255):e[n]=ti(e[n]);return{data:e,width:t.width,height:t.height}}else return Ut("ImageUtils.sRGBToLinear(): Unsupported image type. No color space conversion applied."),t}},lp=0,bs=class{constructor(t=null){this.isTextureSource=!0,Object.defineProperty(this,"id",{value:lp++}),this.uuid=Ti(),this.data=t,this.dataReady=!0,this.version=0}getSize(t){let e=this.data;return typeof HTMLVideoElement<"u"&&e instanceof HTMLVideoElement?t.set(e.videoWidth,e.videoHeight,0):typeof VideoFrame<"u"&&e instanceof VideoFrame?t.set(e.displayWidth,e.displayHeight,0):e!==null?t.set(e.width||0,e.height||0,e.depth||0):t.set(0,0,0),t}set needsUpdate(t){t===!0&&this.version++}toJSON(t){let e=t===void 0||typeof t=="string";if(!e&&t.images[this.uuid]!==void 0)return t.images[this.uuid];let n={uuid:this.uuid,url:""},s=this.data;if(s!==null){let r;if(Array.isArray(s)){r=[];for(let a=0,o=s.length;a<o;a++)s[a].isDataTexture?r.push(yl(s[a].image)):r.push(yl(s[a]))}else r=yl(s);n.url=r}return e||(t.images[this.uuid]=n),n}};function yl(i){return typeof HTMLImageElement<"u"&&i instanceof HTMLImageElement||typeof HTMLCanvasElement<"u"&&i instanceof HTMLCanvasElement||typeof ImageBitmap<"u"&&i instanceof ImageBitmap?Na.getDataURL(i):i.data?{data:Array.from(i.data),width:i.width,height:i.height,type:i.data.constructor.name}:(Ut("Texture: Unable to serialize Texture."),{})}var cp=0,bl=new O,rn=class i extends Rn{constructor(t=i.DEFAULT_IMAGE,e=i.DEFAULT_MAPPING,n=Bn,s=Bn,r=en,a=si,o=Nn,l=on,c=i.DEFAULT_ANISOTROPY,h=ai){super(),this.isTexture=!0,Object.defineProperty(this,"id",{value:cp++}),this.uuid=Ti(),this.name="",this.source=new bs(t),this.mipmaps=[],this.mapping=e,this.channel=0,this.wrapS=n,this.wrapT=s,this.magFilter=r,this.minFilter=a,this.anisotropy=c,this.format=o,this.internalFormat=null,this.type=l,this.offset=new Ft(0,0),this.repeat=new Ft(1,1),this.center=new Ft(0,0),this.rotation=0,this.matrixAutoUpdate=!0,this.matrix=new Vt,this.generateMipmaps=!0,this.mipmapsAutoUpdate=!0,this.premultiplyAlpha=!1,this.flipY=!0,this.unpackAlignment=4,this.colorSpace=h,this.userData={},this.updateRanges=[],this.version=0,this.onUpdate=null,this.renderTarget=null,this.isRenderTargetTexture=!1,this.isArrayTexture=!!(t&&t.depth&&t.depth>1),this.pmremVersion=0,this.isPMREMTexture=!1,this.normalized=!1}get width(){return this.source.getSize(bl).x}get height(){return this.source.getSize(bl).y}get depth(){return this.source.getSize(bl).z}get image(){return this.source.data}set image(t){this.source.data=t}updateMatrix(){this.matrix.setUvTransform(this.offset.x,this.offset.y,this.repeat.x,this.repeat.y,this.rotation,this.center.x,this.center.y)}addUpdateRange(t,e){this.updateRanges.push({start:t,count:e})}clearUpdateRanges(){this.updateRanges.length=0}clone(){return new this.constructor().copy(this)}copy(t){return this.name=t.name,this.source=t.source,this.mipmaps=t.mipmaps.slice(0),this.mapping=t.mapping,this.channel=t.channel,this.wrapS=t.wrapS,this.wrapT=t.wrapT,this.magFilter=t.magFilter,this.minFilter=t.minFilter,this.anisotropy=t.anisotropy,this.format=t.format,this.internalFormat=t.internalFormat,this.type=t.type,this.normalized=t.normalized,this.offset.copy(t.offset),this.repeat.copy(t.repeat),this.center.copy(t.center),this.rotation=t.rotation,this.matrixAutoUpdate=t.matrixAutoUpdate,this.matrix.copy(t.matrix),this.generateMipmaps=t.generateMipmaps,this.mipmapsAutoUpdate=t.mipmapsAutoUpdate,this.premultiplyAlpha=t.premultiplyAlpha,this.flipY=t.flipY,this.unpackAlignment=t.unpackAlignment,this.colorSpace=t.colorSpace,this.renderTarget=t.renderTarget,this.isRenderTargetTexture=t.isRenderTargetTexture,this.isPMREMTexture=t.isPMREMTexture,this.isArrayTexture=t.isArrayTexture,this.userData=JSON.parse(JSON.stringify(t.userData)),this.needsUpdate=!0,this}setValues(t){for(let e in t){let n=t[e];if(n===void 0){Ut(`Texture.setValues(): parameter '${e}' has value of undefined.`);continue}let s=this[e];if(s===void 0){Ut(`Texture.setValues(): property '${e}' does not exist.`);continue}s&&n&&s.isVector2&&n.isVector2||s&&n&&s.isVector3&&n.isVector3||s&&n&&s.isMatrix3&&n.isMatrix3?s.copy(n):this[e]=n}}toJSON(t){let e=t===void 0||typeof t=="string";if(!e&&t.textures[this.uuid]!==void 0)return t.textures[this.uuid];let n={metadata:{version:4.7,type:"Texture",generator:"Texture.toJSON"},uuid:this.uuid,name:this.name,image:this.source.toJSON(t).uuid,mapping:this.mapping,channel:this.channel,repeat:[this.repeat.x,this.repeat.y],offset:[this.offset.x,this.offset.y],center:[this.center.x,this.center.y],rotation:this.rotation,wrap:[this.wrapS,this.wrapT],format:this.format,internalFormat:this.internalFormat,type:this.type,normalized:this.normalized,colorSpace:this.colorSpace,minFilter:this.minFilter,magFilter:this.magFilter,anisotropy:this.anisotropy,flipY:this.flipY,generateMipmaps:this.generateMipmaps,mipmapsAutoUpdate:this.mipmapsAutoUpdate,premultiplyAlpha:this.premultiplyAlpha,unpackAlignment:this.unpackAlignment};return Object.keys(this.userData).length>0&&(n.userData=this.userData),e||(t.textures[this.uuid]=n),n}dispose(){this.dispatchEvent({type:"dispose"})}transformUv(t){if(this.mapping!==lc)return t;if(t.applyMatrix3(this.matrix),t.x<0||t.x>1)switch(this.wrapS){case Ia:t.x=t.x-Math.floor(t.x);break;case Bn:t.x=t.x<0?0:1;break;case La:Math.abs(Math.floor(t.x)%2)===1?t.x=Math.ceil(t.x)-t.x:t.x=t.x-Math.floor(t.x);break}if(t.y<0||t.y>1)switch(this.wrapT){case Ia:t.y=t.y-Math.floor(t.y);break;case Bn:t.y=t.y<0?0:1;break;case La:Math.abs(Math.floor(t.y)%2)===1?t.y=Math.ceil(t.y)-t.y:t.y=t.y-Math.floor(t.y);break}return this.flipY&&(t.y=1-t.y),t}set needsUpdate(t){t===!0&&(this.version++,this.source.needsUpdate=!0)}set needsPMREMUpdate(t){t===!0&&this.pmremVersion++}};rn.DEFAULT_IMAGE=null;rn.DEFAULT_MAPPING=lc;rn.DEFAULT_ANISOTROPY=1;var re=class{static{this.prototype.isVector4=!0}constructor(t=0,e=0,n=0,s=1){this.x=t,this.y=e,this.z=n,this.w=s}get width(){return this.z}set width(t){this.z=t}get height(){return this.w}set height(t){this.w=t}set(t,e,n,s){return this.x=t,this.y=e,this.z=n,this.w=s,this}setScalar(t){return this.x=t,this.y=t,this.z=t,this.w=t,this}setX(t){return this.x=t,this}setY(t){return this.y=t,this}setZ(t){return this.z=t,this}setW(t){return this.w=t,this}setComponent(t,e){switch(t){case 0:this.x=e;break;case 1:this.y=e;break;case 2:this.z=e;break;case 3:this.w=e;break;default:throw new Error("THREE.Vector4: index is out of range: "+t)}return this}getComponent(t){switch(t){case 0:return this.x;case 1:return this.y;case 2:return this.z;case 3:return this.w;default:throw new Error("THREE.Vector4: index is out of range: "+t)}}clone(){return new this.constructor(this.x,this.y,this.z,this.w)}copy(t){return this.x=t.x,this.y=t.y,this.z=t.z,this.w=t.w!==void 0?t.w:1,this}add(t){return this.x+=t.x,this.y+=t.y,this.z+=t.z,this.w+=t.w,this}addScalar(t){return this.x+=t,this.y+=t,this.z+=t,this.w+=t,this}addVectors(t,e){return this.x=t.x+e.x,this.y=t.y+e.y,this.z=t.z+e.z,this.w=t.w+e.w,this}addScaledVector(t,e){return this.x+=t.x*e,this.y+=t.y*e,this.z+=t.z*e,this.w+=t.w*e,this}sub(t){return this.x-=t.x,this.y-=t.y,this.z-=t.z,this.w-=t.w,this}subScalar(t){return this.x-=t,this.y-=t,this.z-=t,this.w-=t,this}subVectors(t,e){return this.x=t.x-e.x,this.y=t.y-e.y,this.z=t.z-e.z,this.w=t.w-e.w,this}multiply(t){return this.x*=t.x,this.y*=t.y,this.z*=t.z,this.w*=t.w,this}multiplyScalar(t){return this.x*=t,this.y*=t,this.z*=t,this.w*=t,this}applyMatrix4(t){let e=this.x,n=this.y,s=this.z,r=this.w,a=t.elements;return this.x=a[0]*e+a[4]*n+a[8]*s+a[12]*r,this.y=a[1]*e+a[5]*n+a[9]*s+a[13]*r,this.z=a[2]*e+a[6]*n+a[10]*s+a[14]*r,this.w=a[3]*e+a[7]*n+a[11]*s+a[15]*r,this}divide(t){return this.x/=t.x,this.y/=t.y,this.z/=t.z,this.w/=t.w,this}divideScalar(t){return this.multiplyScalar(1/t)}setAxisAngleFromQuaternion(t){this.w=2*Math.acos(t.w);let e=Math.sqrt(1-t.w*t.w);return e<1e-4?(this.x=1,this.y=0,this.z=0):(this.x=t.x/e,this.y=t.y/e,this.z=t.z/e),this}setAxisAngleFromRotationMatrix(t){let e,n,s,r,l=t.elements,c=l[0],h=l[4],d=l[8],u=l[1],m=l[5],p=l[9],x=l[2],f=l[6],_=l[10];if(Math.abs(h-u)<.01&&Math.abs(d-x)<.01&&Math.abs(p-f)<.01){if(Math.abs(h+u)<.1&&Math.abs(d+x)<.1&&Math.abs(p+f)<.1&&Math.abs(c+m+_-3)<.1)return this.set(1,0,0,0),this;e=Math.PI;let w=(c+1)/2,M=(m+1)/2,A=(_+1)/2,C=(h+u)/4,v=(d+x)/4,b=(p+f)/4;return w>M&&w>A?w<.01?(n=0,s=.707106781,r=.707106781):(n=Math.sqrt(w),s=C/n,r=v/n):M>A?M<.01?(n=.707106781,s=0,r=.707106781):(s=Math.sqrt(M),n=C/s,r=b/s):A<.01?(n=.707106781,s=.707106781,r=0):(r=Math.sqrt(A),n=v/r,s=b/r),this.set(n,s,r,e),this}let y=Math.sqrt((f-p)*(f-p)+(d-x)*(d-x)+(u-h)*(u-h));return Math.abs(y)<.001&&(y=1),this.x=(f-p)/y,this.y=(d-x)/y,this.z=(u-h)/y,this.w=Math.acos((c+m+_-1)/2),this}setFromMatrixPosition(t){let e=t.elements;return this.x=e[12],this.y=e[13],this.z=e[14],this.w=e[15],this}min(t){return this.x=Math.min(this.x,t.x),this.y=Math.min(this.y,t.y),this.z=Math.min(this.z,t.z),this.w=Math.min(this.w,t.w),this}max(t){return this.x=Math.max(this.x,t.x),this.y=Math.max(this.y,t.y),this.z=Math.max(this.z,t.z),this.w=Math.max(this.w,t.w),this}clamp(t,e){return this.x=Wt(this.x,t.x,e.x),this.y=Wt(this.y,t.y,e.y),this.z=Wt(this.z,t.z,e.z),this.w=Wt(this.w,t.w,e.w),this}clampScalar(t,e){return this.x=Wt(this.x,t,e),this.y=Wt(this.y,t,e),this.z=Wt(this.z,t,e),this.w=Wt(this.w,t,e),this}clampLength(t,e){let n=this.length();return this.divideScalar(n||1).multiplyScalar(Wt(n,t,e))}floor(){return this.x=Math.floor(this.x),this.y=Math.floor(this.y),this.z=Math.floor(this.z),this.w=Math.floor(this.w),this}ceil(){return this.x=Math.ceil(this.x),this.y=Math.ceil(this.y),this.z=Math.ceil(this.z),this.w=Math.ceil(this.w),this}round(){return this.x=Math.round(this.x),this.y=Math.round(this.y),this.z=Math.round(this.z),this.w=Math.round(this.w),this}roundToZero(){return this.x=Math.trunc(this.x),this.y=Math.trunc(this.y),this.z=Math.trunc(this.z),this.w=Math.trunc(this.w),this}negate(){return this.x=-this.x,this.y=-this.y,this.z=-this.z,this.w=-this.w,this}dot(t){return this.x*t.x+this.y*t.y+this.z*t.z+this.w*t.w}lengthSq(){return this.x*this.x+this.y*this.y+this.z*this.z+this.w*this.w}length(){return Math.sqrt(this.x*this.x+this.y*this.y+this.z*this.z+this.w*this.w)}manhattanLength(){return Math.abs(this.x)+Math.abs(this.y)+Math.abs(this.z)+Math.abs(this.w)}normalize(){return this.divideScalar(this.length()||1)}setLength(t){return this.normalize().multiplyScalar(t)}lerp(t,e){return this.x+=(t.x-this.x)*e,this.y+=(t.y-this.y)*e,this.z+=(t.z-this.z)*e,this.w+=(t.w-this.w)*e,this}lerpVectors(t,e,n){return this.x=t.x+(e.x-t.x)*n,this.y=t.y+(e.y-t.y)*n,this.z=t.z+(e.z-t.z)*n,this.w=t.w+(e.w-t.w)*n,this}equals(t){return t.x===this.x&&t.y===this.y&&t.z===this.z&&t.w===this.w}fromArray(t,e=0){return this.x=t[e],this.y=t[e+1],this.z=t[e+2],this.w=t[e+3],this}toArray(t=[],e=0){return t[e]=this.x,t[e+1]=this.y,t[e+2]=this.z,t[e+3]=this.w,t}fromBufferAttribute(t,e){return this.x=t.getX(e),this.y=t.getY(e),this.z=t.getZ(e),this.w=t.getW(e),this}random(){return this.x=Math.random(),this.y=Math.random(),this.z=Math.random(),this.w=Math.random(),this}*[Symbol.iterator](){yield this.x,yield this.y,yield this.z,yield this.w}},Ua=class extends Rn{constructor(t=1,e=1,n={}){super(),n=Object.assign({generateMipmaps:!1,internalFormat:null,minFilter:en,depthBuffer:!0,stencilBuffer:!1,resolveColorBuffer:!0,resolveDepthBuffer:!0,resolveStencilBuffer:!0,storeMultisampledColorBuffer:!0,storeMultisampledDepthBuffer:!0,storeMultisampledStencilBuffer:!0,depthTexture:null,samples:0,count:1,depth:1,multiview:!1,useArrayDepthTexture:!1},n),this.isRenderTarget=!0,this.width=t,this.height=e,this.depth=n.depth,this.scissor=new re(0,0,t,e),this.scissorTest=!1,this.viewport=new re(0,0,t,e),this.textures=[];let s=n.count;for(let r=0;r<s;r++)this.textures[r]=new rn({width:t,height:e,depth:n.depth}),this.textures[r].isRenderTargetTexture=!0,this.textures[r].renderTarget=this;this._setTextureOptions(n),this.depthBuffer=n.depthBuffer,this.stencilBuffer=n.stencilBuffer,this.resolveColorBuffer=n.resolveColorBuffer,this.resolveDepthBuffer=n.resolveDepthBuffer,this.resolveStencilBuffer=n.resolveStencilBuffer,this.storeMultisampledColorBuffer=n.storeMultisampledColorBuffer,this.storeMultisampledDepthBuffer=n.storeMultisampledDepthBuffer,this.storeMultisampledStencilBuffer=n.storeMultisampledStencilBuffer,this._depthTexture=null,this.depthTexture=n.depthTexture,this.samples=n.samples,this.multiview=n.multiview,this.useArrayDepthTexture=n.useArrayDepthTexture}_setTextureOptions(t={}){let e={minFilter:en,generateMipmaps:!1,flipY:!1,internalFormat:null};t.mapping!==void 0&&(e.mapping=t.mapping),t.wrapS!==void 0&&(e.wrapS=t.wrapS),t.wrapT!==void 0&&(e.wrapT=t.wrapT),t.wrapR!==void 0&&(e.wrapR=t.wrapR),t.magFilter!==void 0&&(e.magFilter=t.magFilter),t.minFilter!==void 0&&(e.minFilter=t.minFilter),t.format!==void 0&&(e.format=t.format),t.type!==void 0&&(e.type=t.type),t.anisotropy!==void 0&&(e.anisotropy=t.anisotropy),t.colorSpace!==void 0&&(e.colorSpace=t.colorSpace),t.flipY!==void 0&&(e.flipY=t.flipY),t.generateMipmaps!==void 0&&(e.generateMipmaps=t.generateMipmaps),t.mipmapsAutoUpdate!==void 0&&(e.mipmapsAutoUpdate=t.mipmapsAutoUpdate),t.internalFormat!==void 0&&(e.internalFormat=t.internalFormat);for(let n=0;n<this.textures.length;n++)this.textures[n].setValues(e)}get texture(){return this.textures[0]}set texture(t){this.textures[0]=t}set depthTexture(t){this._depthTexture!==null&&this._depthTexture.renderTarget===this&&(this._depthTexture.renderTarget=null),t!==null&&t.renderTarget===null&&(t.renderTarget=this),this._depthTexture=t}get depthTexture(){return this._depthTexture}setSize(t,e,n=1){if(this.width!==t||this.height!==e||this.depth!==n){this.width=t,this.height=e,this.depth=n;for(let s=0,r=this.textures.length;s<r;s++)this.textures[s].image.width=t,this.textures[s].image.height=e,this.textures[s].image.depth=n,this.textures[s].isData3DTexture!==!0&&(this.textures[s].isArrayTexture=this.textures[s].image.depth>1);this.dispose()}this.viewport.set(0,0,t,e),this.scissor.set(0,0,t,e)}clone(){return new this.constructor().copy(this)}copy(t){this.width=t.width,this.height=t.height,this.depth=t.depth,this.scissor.copy(t.scissor),this.scissorTest=t.scissorTest,this.viewport.copy(t.viewport),this.textures.length=0;for(let e=0,n=t.textures.length;e<n;e++){this.textures[e]=t.textures[e].clone(),this.textures[e].isRenderTargetTexture=!0,this.textures[e].renderTarget=this;let s=Object.assign({},t.textures[e].image);this.textures[e].source=new bs(s)}if(this.depthBuffer=t.depthBuffer,this.stencilBuffer=t.stencilBuffer,this.resolveColorBuffer=t.resolveColorBuffer,this.resolveDepthBuffer=t.resolveDepthBuffer,this.resolveStencilBuffer=t.resolveStencilBuffer,this.storeMultisampledColorBuffer=t.storeMultisampledColorBuffer,this.storeMultisampledDepthBuffer=t.storeMultisampledDepthBuffer,this.storeMultisampledStencilBuffer=t.storeMultisampledStencilBuffer,t.depthTexture!==null)if(t.depthTexture.renderTarget===t){let e=t.depthTexture.clone();e.renderTarget=null,this.depthTexture=e}else this.depthTexture=t.depthTexture;else this.depthTexture=null;return this.samples=t.samples,this.multiview=t.multiview,this.useArrayDepthTexture=t.useArrayDepthTexture,this}dispose(){this.dispatchEvent({type:"dispose"})}},dn=class extends Ua{constructor(t=1,e=1,n={}){super(t,e,n),this.isWebGLRenderTarget=!0}},ir=class extends rn{constructor(t=null,e=1,n=1,s=1){super(null),this.isDataArrayTexture=!0,this.image={data:t,width:e,height:n,depth:s},this.magFilter=Be,this.minFilter=Be,this.wrapR=Bn,this.generateMipmaps=!1,this.flipY=!1,this.unpackAlignment=1,this.layerUpdates=new Set}copy(t){return super.copy(t),this.wrapR=t.wrapR,this}addLayerUpdate(t){this.layerUpdates.add(t)}clearLayerUpdates(){this.layerUpdates.clear()}};var Fa=class extends rn{constructor(t=null,e=1,n=1,s=1){super(null),this.isData3DTexture=!0,this.image={data:t,width:e,height:n,depth:s},this.magFilter=Be,this.minFilter=Be,this.wrapR=Bn,this.generateMipmaps=!1,this.flipY=!1,this.unpackAlignment=1}copy(t){return super.copy(t),this.wrapR=t.wrapR,this}};var Jt=class i{static{this.prototype.isMatrix4=!0}constructor(t,e,n,s,r,a,o,l,c,h,d,u,m,p,x,f){this.elements=[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1],t!==void 0&&this.set(t,e,n,s,r,a,o,l,c,h,d,u,m,p,x,f)}set(t,e,n,s,r,a,o,l,c,h,d,u,m,p,x,f){let _=this.elements;return _[0]=t,_[4]=e,_[8]=n,_[12]=s,_[1]=r,_[5]=a,_[9]=o,_[13]=l,_[2]=c,_[6]=h,_[10]=d,_[14]=u,_[3]=m,_[7]=p,_[11]=x,_[15]=f,this}identity(){return this.set(1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1),this}clone(){return new i().fromArray(this.elements)}copy(t){let e=this.elements,n=t.elements;return e[0]=n[0],e[1]=n[1],e[2]=n[2],e[3]=n[3],e[4]=n[4],e[5]=n[5],e[6]=n[6],e[7]=n[7],e[8]=n[8],e[9]=n[9],e[10]=n[10],e[11]=n[11],e[12]=n[12],e[13]=n[13],e[14]=n[14],e[15]=n[15],this}copyPosition(t){let e=this.elements,n=t.elements;return e[12]=n[12],e[13]=n[13],e[14]=n[14],this}setFromMatrix3(t){let e=t.elements;return this.set(e[0],e[3],e[6],0,e[1],e[4],e[7],0,e[2],e[5],e[8],0,0,0,0,1),this}extractBasis(t,e,n){return this.determinantAffine()===0?(t.set(1,0,0),e.set(0,1,0),n.set(0,0,1),this):(t.setFromMatrixColumn(this,0),e.setFromMatrixColumn(this,1),n.setFromMatrixColumn(this,2),this)}makeBasis(t,e,n){return this.set(t.x,e.x,n.x,0,t.y,e.y,n.y,0,t.z,e.z,n.z,0,0,0,0,1),this}extractRotation(t){if(t.determinantAffine()===0)return this.identity();let e=this.elements,n=t.elements,s=1/es.setFromMatrixColumn(t,0).length(),r=1/es.setFromMatrixColumn(t,1).length(),a=1/es.setFromMatrixColumn(t,2).length();return e[0]=n[0]*s,e[1]=n[1]*s,e[2]=n[2]*s,e[3]=0,e[4]=n[4]*r,e[5]=n[5]*r,e[6]=n[6]*r,e[7]=0,e[8]=n[8]*a,e[9]=n[9]*a,e[10]=n[10]*a,e[11]=0,e[12]=0,e[13]=0,e[14]=0,e[15]=1,this}makeRotationFromEuler(t){let e=this.elements,n=t.x,s=t.y,r=t.z,a=Math.cos(n),o=Math.sin(n),l=Math.cos(s),c=Math.sin(s),h=Math.cos(r),d=Math.sin(r);if(t.order==="XYZ"){let u=a*h,m=a*d,p=o*h,x=o*d;e[0]=l*h,e[4]=-l*d,e[8]=c,e[1]=m+p*c,e[5]=u-x*c,e[9]=-o*l,e[2]=x-u*c,e[6]=p+m*c,e[10]=a*l}else if(t.order==="YXZ"){let u=l*h,m=l*d,p=c*h,x=c*d;e[0]=u+x*o,e[4]=p*o-m,e[8]=a*c,e[1]=a*d,e[5]=a*h,e[9]=-o,e[2]=m*o-p,e[6]=x+u*o,e[10]=a*l}else if(t.order==="ZXY"){let u=l*h,m=l*d,p=c*h,x=c*d;e[0]=u-x*o,e[4]=-a*d,e[8]=p+m*o,e[1]=m+p*o,e[5]=a*h,e[9]=x-u*o,e[2]=-a*c,e[6]=o,e[10]=a*l}else if(t.order==="ZYX"){let u=a*h,m=a*d,p=o*h,x=o*d;e[0]=l*h,e[4]=p*c-m,e[8]=u*c+x,e[1]=l*d,e[5]=x*c+u,e[9]=m*c-p,e[2]=-c,e[6]=o*l,e[10]=a*l}else if(t.order==="YZX"){let u=a*l,m=a*c,p=o*l,x=o*c;e[0]=l*h,e[4]=x-u*d,e[8]=p*d+m,e[1]=d,e[5]=a*h,e[9]=-o*h,e[2]=-c*h,e[6]=m*d+p,e[10]=u-x*d}else if(t.order==="XZY"){let u=a*l,m=a*c,p=o*l,x=o*c;e[0]=l*h,e[4]=-d,e[8]=c*h,e[1]=u*d+x,e[5]=a*h,e[9]=m*d-p,e[2]=p*d-m,e[6]=o*h,e[10]=x*d+u}return e[3]=0,e[7]=0,e[11]=0,e[12]=0,e[13]=0,e[14]=0,e[15]=1,this}makeRotationFromQuaternion(t){return this.compose(hp,t,up)}lookAt(t,e,n){let s=this.elements;return ln.subVectors(t,e),ln.lengthSq()===0&&(ln.z=1),ln.normalize(),di.crossVectors(n,ln),di.lengthSq()===0&&(Math.abs(n.z)===1?ln.x+=1e-4:ln.z+=1e-4,ln.normalize(),di.crossVectors(n,ln)),di.normalize(),Jr.crossVectors(ln,di),s[0]=di.x,s[4]=Jr.x,s[8]=ln.x,s[1]=di.y,s[5]=Jr.y,s[9]=ln.y,s[2]=di.z,s[6]=Jr.z,s[10]=ln.z,this}multiply(t){return this.multiplyMatrices(this,t)}premultiply(t){return this.multiplyMatrices(t,this)}multiplyMatrices(t,e){let n=t.elements,s=e.elements,r=this.elements,a=n[0],o=n[4],l=n[8],c=n[12],h=n[1],d=n[5],u=n[9],m=n[13],p=n[2],x=n[6],f=n[10],_=n[14],y=n[3],w=n[7],M=n[11],A=n[15],C=s[0],v=s[4],b=s[8],D=s[12],E=s[1],P=s[5],I=s[9],F=s[13],L=s[2],V=s[6],G=s[10],H=s[14],st=s[3],q=s[7],Q=s[11],it=s[15];return r[0]=a*C+o*E+l*L+c*st,r[4]=a*v+o*P+l*V+c*q,r[8]=a*b+o*I+l*G+c*Q,r[12]=a*D+o*F+l*H+c*it,r[1]=h*C+d*E+u*L+m*st,r[5]=h*v+d*P+u*V+m*q,r[9]=h*b+d*I+u*G+m*Q,r[13]=h*D+d*F+u*H+m*it,r[2]=p*C+x*E+f*L+_*st,r[6]=p*v+x*P+f*V+_*q,r[10]=p*b+x*I+f*G+_*Q,r[14]=p*D+x*F+f*H+_*it,r[3]=y*C+w*E+M*L+A*st,r[7]=y*v+w*P+M*V+A*q,r[11]=y*b+w*I+M*G+A*Q,r[15]=y*D+w*F+M*H+A*it,this}multiplyScalar(t){let e=this.elements;return e[0]*=t,e[4]*=t,e[8]*=t,e[12]*=t,e[1]*=t,e[5]*=t,e[9]*=t,e[13]*=t,e[2]*=t,e[6]*=t,e[10]*=t,e[14]*=t,e[3]*=t,e[7]*=t,e[11]*=t,e[15]*=t,this}determinant(){let t=this.elements,e=t[0],n=t[4],s=t[8],r=t[12],a=t[1],o=t[5],l=t[9],c=t[13],h=t[2],d=t[6],u=t[10],m=t[14],p=t[3],x=t[7],f=t[11],_=t[15],y=l*m-c*u,w=o*m-c*d,M=o*u-l*d,A=a*m-c*h,C=a*u-l*h,v=a*d-o*h;return e*(x*y-f*w+_*M)-n*(p*y-f*A+_*C)+s*(p*w-x*A+_*v)-r*(p*M-x*C+f*v)}determinantAffine(){let t=this.elements,e=t[0],n=t[4],s=t[8],r=t[1],a=t[5],o=t[9],l=t[2],c=t[6],h=t[10];return e*(a*h-o*c)-n*(r*h-o*l)+s*(r*c-a*l)}transpose(){let t=this.elements,e;return e=t[1],t[1]=t[4],t[4]=e,e=t[2],t[2]=t[8],t[8]=e,e=t[6],t[6]=t[9],t[9]=e,e=t[3],t[3]=t[12],t[12]=e,e=t[7],t[7]=t[13],t[13]=e,e=t[11],t[11]=t[14],t[14]=e,this}setPosition(t,e,n){let s=this.elements;return t.isVector3?(s[12]=t.x,s[13]=t.y,s[14]=t.z):(s[12]=t,s[13]=e,s[14]=n),this}invert(){let t=this.elements,e=t[0],n=t[1],s=t[2],r=t[3],a=t[4],o=t[5],l=t[6],c=t[7],h=t[8],d=t[9],u=t[10],m=t[11],p=t[12],x=t[13],f=t[14],_=t[15],y=e*o-n*a,w=e*l-s*a,M=e*c-r*a,A=n*l-s*o,C=n*c-r*o,v=s*c-r*l,b=h*x-d*p,D=h*f-u*p,E=h*_-m*p,P=d*f-u*x,I=d*_-m*x,F=u*_-m*f,L=y*F-w*I+M*P+A*E-C*D+v*b;if(L===0)return this.set(0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0);let V=1/L;return t[0]=(o*F-l*I+c*P)*V,t[1]=(s*I-n*F-r*P)*V,t[2]=(x*v-f*C+_*A)*V,t[3]=(u*C-d*v-m*A)*V,t[4]=(l*E-a*F-c*D)*V,t[5]=(e*F-s*E+r*D)*V,t[6]=(f*M-p*v-_*w)*V,t[7]=(h*v-u*M+m*w)*V,t[8]=(a*I-o*E+c*b)*V,t[9]=(n*E-e*I-r*b)*V,t[10]=(p*C-x*M+_*y)*V,t[11]=(d*M-h*C-m*y)*V,t[12]=(o*D-a*P-l*b)*V,t[13]=(e*P-n*D+s*b)*V,t[14]=(x*w-p*A-f*y)*V,t[15]=(h*A-d*w+u*y)*V,this}scale(t){let e=this.elements,n=t.x,s=t.y,r=t.z;return e[0]*=n,e[4]*=s,e[8]*=r,e[1]*=n,e[5]*=s,e[9]*=r,e[2]*=n,e[6]*=s,e[10]*=r,e[3]*=n,e[7]*=s,e[11]*=r,this}getMaxScaleOnAxis(){let t=this.elements,e=t[0]*t[0]+t[1]*t[1]+t[2]*t[2],n=t[4]*t[4]+t[5]*t[5]+t[6]*t[6],s=t[8]*t[8]+t[9]*t[9]+t[10]*t[10];return Math.sqrt(Math.max(e,n,s))}makeTranslation(t,e,n){return t.isVector3?this.set(1,0,0,t.x,0,1,0,t.y,0,0,1,t.z,0,0,0,1):this.set(1,0,0,t,0,1,0,e,0,0,1,n,0,0,0,1),this}makeRotationX(t){let e=Math.cos(t),n=Math.sin(t);return this.set(1,0,0,0,0,e,-n,0,0,n,e,0,0,0,0,1),this}makeRotationY(t){let e=Math.cos(t),n=Math.sin(t);return this.set(e,0,n,0,0,1,0,0,-n,0,e,0,0,0,0,1),this}makeRotationZ(t){let e=Math.cos(t),n=Math.sin(t);return this.set(e,-n,0,0,n,e,0,0,0,0,1,0,0,0,0,1),this}makeRotationAxis(t,e){let n=Math.cos(e),s=Math.sin(e),r=1-n,a=t.x,o=t.y,l=t.z,c=r*a,h=r*o;return this.set(c*a+n,c*o-s*l,c*l+s*o,0,c*o+s*l,h*o+n,h*l-s*a,0,c*l-s*o,h*l+s*a,r*l*l+n,0,0,0,0,1),this}makeScale(t,e,n){return this.set(t,0,0,0,0,e,0,0,0,0,n,0,0,0,0,1),this}makeShear(t,e,n,s,r,a){return this.set(1,n,r,0,t,1,a,0,e,s,1,0,0,0,0,1),this}compose(t,e,n){let s=this.elements,r=e._x,a=e._y,o=e._z,l=e._w,c=r+r,h=a+a,d=o+o,u=r*c,m=r*h,p=r*d,x=a*h,f=a*d,_=o*d,y=l*c,w=l*h,M=l*d,A=n.x,C=n.y,v=n.z;return s[0]=(1-(x+_))*A,s[1]=(m+M)*A,s[2]=(p-w)*A,s[3]=0,s[4]=(m-M)*C,s[5]=(1-(u+_))*C,s[6]=(f+y)*C,s[7]=0,s[8]=(p+w)*v,s[9]=(f-y)*v,s[10]=(1-(u+x))*v,s[11]=0,s[12]=t.x,s[13]=t.y,s[14]=t.z,s[15]=1,this}decompose(t,e,n){let s=this.elements;t.x=s[12],t.y=s[13],t.z=s[14];let r=this.determinantAffine();if(r===0)return n.set(1,1,1),e.identity(),this;let a=es.set(s[0],s[1],s[2]).length(),o=es.set(s[4],s[5],s[6]).length(),l=es.set(s[8],s[9],s[10]).length();r<0&&(a=-a),En.copy(this);let c=1/a,h=1/o,d=1/l;return En.elements[0]*=c,En.elements[1]*=c,En.elements[2]*=c,En.elements[4]*=h,En.elements[5]*=h,En.elements[6]*=h,En.elements[8]*=d,En.elements[9]*=d,En.elements[10]*=d,e.setFromRotationMatrix(En),n.x=a,n.y=o,n.z=l,this}makePerspective(t,e,n,s,r,a,o=_n,l=!1){let c=this.elements,h=2*r/(e-t),d=2*r/(n-s),u=(e+t)/(e-t),m=(n+s)/(n-s),p,x;if(l)p=r/(a-r),x=a*r/(a-r);else if(o===_n)p=-(a+r)/(a-r),x=-2*a*r/(a-r);else if(o===xs)p=-a/(a-r),x=-a*r/(a-r);else throw new Error("THREE.Matrix4.makePerspective(): Invalid coordinate system: "+o);return c[0]=h,c[4]=0,c[8]=u,c[12]=0,c[1]=0,c[5]=d,c[9]=m,c[13]=0,c[2]=0,c[6]=0,c[10]=p,c[14]=x,c[3]=0,c[7]=0,c[11]=-1,c[15]=0,this}makeOrthographic(t,e,n,s,r,a,o=_n,l=!1){let c=this.elements,h=2/(e-t),d=2/(n-s),u=-(e+t)/(e-t),m=-(n+s)/(n-s),p,x;if(l)p=1/(a-r),x=a/(a-r);else if(o===_n)p=-2/(a-r),x=-(a+r)/(a-r);else if(o===xs)p=-1/(a-r),x=-r/(a-r);else throw new Error("THREE.Matrix4.makeOrthographic(): Invalid coordinate system: "+o);return c[0]=h,c[4]=0,c[8]=0,c[12]=u,c[1]=0,c[5]=d,c[9]=0,c[13]=m,c[2]=0,c[6]=0,c[10]=p,c[14]=x,c[3]=0,c[7]=0,c[11]=0,c[15]=1,this}equals(t){let e=this.elements,n=t.elements;for(let s=0;s<16;s++)if(e[s]!==n[s])return!1;return!0}fromArray(t,e=0){for(let n=0;n<16;n++)this.elements[n]=t[n+e];return this}toArray(t=[],e=0){let n=this.elements;return t[e]=n[0],t[e+1]=n[1],t[e+2]=n[2],t[e+3]=n[3],t[e+4]=n[4],t[e+5]=n[5],t[e+6]=n[6],t[e+7]=n[7],t[e+8]=n[8],t[e+9]=n[9],t[e+10]=n[10],t[e+11]=n[11],t[e+12]=n[12],t[e+13]=n[13],t[e+14]=n[14],t[e+15]=n[15],t}},es=new O,En=new Jt,hp=new O(0,0,0),up=new O(1,1,1),di=new O,Jr=new O,ln=new O,Ch=new Jt,Rh=new xn,kn=class i{constructor(t=0,e=0,n=0,s=i.DEFAULT_ORDER){this.isEuler=!0,this._x=t,this._y=e,this._z=n,this._order=s}get x(){return this._x}set x(t){this._x=t,this._onChangeCallback()}get y(){return this._y}set y(t){this._y=t,this._onChangeCallback()}get z(){return this._z}set z(t){this._z=t,this._onChangeCallback()}get order(){return this._order}set order(t){this._order=t,this._onChangeCallback()}set(t,e,n,s=this._order){return this._x=t,this._y=e,this._z=n,this._order=s,this._onChangeCallback(),this}clone(){return new this.constructor(this._x,this._y,this._z,this._order)}copy(t){return this._x=t._x,this._y=t._y,this._z=t._z,this._order=t._order,this._onChangeCallback(),this}setFromRotationMatrix(t,e=this._order,n=!0){let s=t.elements,r=s[0],a=s[4],o=s[8],l=s[1],c=s[5],h=s[9],d=s[2],u=s[6],m=s[10];switch(e){case"XYZ":this._y=Math.asin(Wt(o,-1,1)),Math.abs(o)<.9999999?(this._x=Math.atan2(-h,m),this._z=Math.atan2(-a,r)):(this._x=Math.atan2(u,c),this._z=0);break;case"YXZ":this._x=Math.asin(-Wt(h,-1,1)),Math.abs(h)<.9999999?(this._y=Math.atan2(o,m),this._z=Math.atan2(l,c)):(this._y=Math.atan2(-d,r),this._z=0);break;case"ZXY":this._x=Math.asin(Wt(u,-1,1)),Math.abs(u)<.9999999?(this._y=Math.atan2(-d,m),this._z=Math.atan2(-a,c)):(this._y=0,this._z=Math.atan2(l,r));break;case"ZYX":this._y=Math.asin(-Wt(d,-1,1)),Math.abs(d)<.9999999?(this._x=Math.atan2(u,m),this._z=Math.atan2(l,r)):(this._x=0,this._z=Math.atan2(-a,c));break;case"YZX":this._z=Math.asin(Wt(l,-1,1)),Math.abs(l)<.9999999?(this._x=Math.atan2(-h,c),this._y=Math.atan2(-d,r)):(this._x=0,this._y=Math.atan2(o,m));break;case"XZY":this._z=Math.asin(-Wt(a,-1,1)),Math.abs(a)<.9999999?(this._x=Math.atan2(u,c),this._y=Math.atan2(o,r)):(this._x=Math.atan2(-h,m),this._y=0);break;default:Ut("Euler: .setFromRotationMatrix() encountered an unknown order: "+e)}return this._order=e,n===!0&&this._onChangeCallback(),this}setFromQuaternion(t,e,n){return Ch.makeRotationFromQuaternion(t),this.setFromRotationMatrix(Ch,e,n)}setFromVector3(t,e=this._order){return this.set(t.x,t.y,t.z,e)}reorder(t){return Rh.setFromEuler(this),this.setFromQuaternion(Rh,t)}equals(t){return t._x===this._x&&t._y===this._y&&t._z===this._z&&t._order===this._order}fromArray(t){return this._x=t[0],this._y=t[1],this._z=t[2],t[3]!==void 0&&(this._order=t[3]),this._onChangeCallback(),this}toArray(t=[],e=0){return t[e]=this._x,t[e+1]=this._y,t[e+2]=this._z,t[e+3]=this._order,t}_onChange(t){return this._onChangeCallback=t,this}_onChangeCallback(){}*[Symbol.iterator](){yield this._x,yield this._y,yield this._z,yield this._order}};kn.DEFAULT_ORDER="XYZ";var Ss=class{constructor(){this.mask=1}set(t){this.mask=(1<<t|0)>>>0}enable(t){this.mask|=1<<t|0}enableAll(){this.mask=-1}toggle(t){this.mask^=1<<t|0}disable(t){this.mask&=~(1<<t|0)}disableAll(){this.mask=0}test(t){return(this.mask&t.mask)!==0}isEnabled(t){return(this.mask&(1<<t|0))!==0}},dp=0,Ph=new O,ns=new xn,Zn=new Jt,jr=new O,Gs=new O,fp=new O,pp=new xn,Ih=new O(1,0,0),Lh=new O(0,1,0),Dh=new O(0,0,1),Nh={type:"added"},mp={type:"removed"},is={type:"childadded",child:null},Sl={type:"childremoved",child:null},Ie=class i extends Rn{constructor(){super(),this.isObject3D=!0,Object.defineProperty(this,"id",{value:dp++}),this.uuid=Ti(),this.name="",this.type="Object3D",this.parent=null,this.children=[],this.up=i.DEFAULT_UP.clone();let t=new O,e=new kn,n=new xn,s=new O(1,1,1);function r(){n.setFromEuler(e,!1)}function a(){e.setFromQuaternion(n,void 0,!1)}e._onChange(r),n._onChange(a),Object.defineProperties(this,{position:{configurable:!0,enumerable:!0,value:t},rotation:{configurable:!0,enumerable:!0,value:e},quaternion:{configurable:!0,enumerable:!0,value:n},scale:{configurable:!0,enumerable:!0,value:s},modelViewMatrix:{value:new Jt},normalMatrix:{value:new Vt}}),this.matrix=new Jt,this.matrixWorld=new Jt,this.matrixAutoUpdate=i.DEFAULT_MATRIX_AUTO_UPDATE,this.matrixWorldAutoUpdate=i.DEFAULT_MATRIX_WORLD_AUTO_UPDATE,this.matrixWorldNeedsUpdate=!1,this.layers=new Ss,this.visible=!0,this.castShadow=!1,this.receiveShadow=!1,this.frustumCulled=!0,this.renderOrder=0,this.animations=[],this.customDepthMaterial=void 0,this.customDistanceMaterial=void 0,this.static=!1,this.userData={},this.pivot=null}onBeforeShadow(){}onAfterShadow(){}onBeforeRender(){}onAfterRender(){}applyMatrix4(t){this.matrixAutoUpdate&&this.updateMatrix(),this.matrix.premultiply(t),this.matrix.decompose(this.position,this.quaternion,this.scale),this.pivot!==null&&this.position.copy(this.pivot).applyMatrix4(this.matrix).sub(this.pivot)}applyQuaternion(t){return this.quaternion.premultiply(t),this}setRotationFromAxisAngle(t,e){this.quaternion.setFromAxisAngle(t,e)}setRotationFromEuler(t){this.quaternion.setFromEuler(t,!0)}setRotationFromMatrix(t){this.quaternion.setFromRotationMatrix(t)}setRotationFromQuaternion(t){this.quaternion.copy(t)}rotateOnAxis(t,e){return ns.setFromAxisAngle(t,e),this.quaternion.multiply(ns),this}rotateOnWorldAxis(t,e){return ns.setFromAxisAngle(t,e),this.quaternion.premultiply(ns),this}rotateX(t){return this.rotateOnAxis(Ih,t)}rotateY(t){return this.rotateOnAxis(Lh,t)}rotateZ(t){return this.rotateOnAxis(Dh,t)}translateOnAxis(t,e){return Ph.copy(t).applyQuaternion(this.quaternion),this.position.add(Ph.multiplyScalar(e)),this}translateX(t){return this.translateOnAxis(Ih,t)}translateY(t){return this.translateOnAxis(Lh,t)}translateZ(t){return this.translateOnAxis(Dh,t)}localToWorld(t){return this.updateWorldMatrix(!0,!1),t.applyMatrix4(this.matrixWorld)}worldToLocal(t){return this.updateWorldMatrix(!0,!1),t.applyMatrix4(Zn.copy(this.matrixWorld).invert())}lookAt(t,e,n){t.isVector3?jr.copy(t):jr.set(t,e,n);let s=this.parent;this.updateWorldMatrix(!0,!1),Gs.setFromMatrixPosition(this.matrixWorld),this.isCamera||this.isLight?Zn.lookAt(Gs,jr,this.up):Zn.lookAt(jr,Gs,this.up),this.quaternion.setFromRotationMatrix(Zn),s&&(Zn.extractRotation(s.matrixWorld),ns.setFromRotationMatrix(Zn),this.quaternion.premultiply(ns.invert()))}add(t){if(arguments.length>1){for(let e=0;e<arguments.length;e++)this.add(arguments[e]);return this}return t===this?(zt("Object3D.add: object can't be added as a child of itself.",t),this):(t&&t.isObject3D?(t.removeFromParent(),t.parent=this,this.children.push(t),t.dispatchEvent(Nh),is.child=t,this.dispatchEvent(is),is.child=null):zt("Object3D.add: object not an instance of THREE.Object3D.",t),this)}remove(t){if(arguments.length>1){for(let n=0;n<arguments.length;n++)this.remove(arguments[n]);return this}let e=this.children.indexOf(t);return e!==-1&&(t.parent=null,this.children.splice(e,1),t.dispatchEvent(mp),Sl.child=t,this.dispatchEvent(Sl),Sl.child=null),this}removeFromParent(){let t=this.parent;return t!==null&&t.remove(this),this}clear(){return this.remove(...this.children)}attach(t){return this.updateWorldMatrix(!0,!1),Zn.copy(this.matrixWorld).invert(),t.parent!==null&&(t.parent.updateWorldMatrix(!0,!1),Zn.multiply(t.parent.matrixWorld)),t.applyMatrix4(Zn),t.removeFromParent(),t.parent=this,this.children.push(t),t.updateWorldMatrix(!1,!0),t.dispatchEvent(Nh),is.child=t,this.dispatchEvent(is),is.child=null,this}getObjectById(t){return this.getObjectByProperty("id",t)}getObjectByName(t){return this.getObjectByProperty("name",t)}getObjectByProperty(t,e){if(this[t]===e)return this;for(let n=0,s=this.children.length;n<s;n++){let a=this.children[n].getObjectByProperty(t,e);if(a!==void 0)return a}}getObjectsByProperty(t,e,n=[]){this[t]===e&&n.push(this);let s=this.children;for(let r=0,a=s.length;r<a;r++)s[r].getObjectsByProperty(t,e,n);return n}getWorldPosition(t){return this.updateWorldMatrix(!0,!1),t.setFromMatrixPosition(this.matrixWorld)}getWorldQuaternion(t){return this.updateWorldMatrix(!0,!1),this.matrixWorld.decompose(Gs,t,fp),t}getWorldScale(t){return this.updateWorldMatrix(!0,!1),this.matrixWorld.decompose(Gs,pp,t),t}getWorldDirection(t){this.updateWorldMatrix(!0,!1);let e=this.matrixWorld.elements;return t.set(e[8],e[9],e[10]).normalize()}raycast(){}intersectsFrustum(){return!0}traverse(t){t(this);let e=this.children;for(let n=0,s=e.length;n<s;n++)e[n].traverse(t)}traverseVisible(t){if(this.visible===!1)return;t(this);let e=this.children;for(let n=0,s=e.length;n<s;n++)e[n].traverseVisible(t)}traverseAncestors(t){let e=this.parent;e!==null&&(t(e),e.traverseAncestors(t))}updateMatrix(){this.matrix.compose(this.position,this.quaternion,this.scale);let t=this.pivot;if(t!==null){let e=t.x,n=t.y,s=t.z,r=this.matrix.elements;r[12]+=e-r[0]*e-r[4]*n-r[8]*s,r[13]+=n-r[1]*e-r[5]*n-r[9]*s,r[14]+=s-r[2]*e-r[6]*n-r[10]*s}this.matrixWorldNeedsUpdate=!0}updateMatrixWorld(t){this.matrixAutoUpdate&&this.updateMatrix(),(this.matrixWorldNeedsUpdate||t)&&(this.matrixWorldAutoUpdate===!0&&(this.parent===null?this.matrixWorld.copy(this.matrix):this.matrixWorld.multiplyMatrices(this.parent.matrixWorld,this.matrix)),this.matrixWorldNeedsUpdate=!1,t=!0);let e=this.children;for(let n=0,s=e.length;n<s;n++)e[n].updateMatrixWorld(t)}updateWorldMatrix(t,e,n=!1){let s=this.parent;if(t===!0&&s!==null&&s.updateWorldMatrix(!0,!1),this.matrixAutoUpdate&&this.updateMatrix(),(this.matrixWorldNeedsUpdate||n)&&(this.matrixWorldAutoUpdate===!0&&(this.parent===null?this.matrixWorld.copy(this.matrix):this.matrixWorld.multiplyMatrices(this.parent.matrixWorld,this.matrix)),this.matrixWorldNeedsUpdate=!1,n=!0),e===!0){let r=this.children;for(let a=0,o=r.length;a<o;a++)r[a].updateWorldMatrix(!1,!0,n)}}toJSON(t){let e=t===void 0||typeof t=="string",n={};e&&(t={geometries:{},materials:{},textures:{},images:{},shapes:{},skeletons:{},animations:{},nodes:{}},n.metadata={version:4.7,type:"Object",generator:"Object3D.toJSON"});let s={};s.uuid=this.uuid,s.type=this.type,s.name=this.name,s.castShadow=this.castShadow,s.receiveShadow=this.receiveShadow,s.visible=this.visible,s.frustumCulled=this.frustumCulled,s.renderOrder=this.renderOrder,s.static=this.static,s.matrixAutoUpdate=this.matrixAutoUpdate,Object.keys(this.userData).length>0&&(s.userData=this.userData),s.layers=this.layers.mask,s.matrix=this.matrix.toArray(),s.up=this.up.toArray(),this.pivot!==null&&(s.pivot=this.pivot.toArray()),this.morphTargetDictionary!==void 0&&(s.morphTargetDictionary=Object.assign({},this.morphTargetDictionary)),this.morphTargetInfluences!==void 0&&(s.morphTargetInfluences=this.morphTargetInfluences.slice()),this.isInstancedMesh&&(s.type="InstancedMesh",s.count=this.count,s.instanceMatrix=this.instanceMatrix.toJSON(),this.instanceColor!==null&&(s.instanceColor=this.instanceColor.toJSON())),this.isBatchedMesh&&(s.type="BatchedMesh",s.perObjectFrustumCulled=this.perObjectFrustumCulled,s.sortObjects=this.sortObjects,s.drawRanges=this._drawRanges,s.reservedRanges=this._reservedRanges,s.geometryInfo=this._geometryInfo.map(o=>({...o,boundingBox:o.boundingBox?o.boundingBox.toJSON():void 0,boundingSphere:o.boundingSphere?o.boundingSphere.toJSON():void 0})),s.instanceInfo=this._instanceInfo.map(o=>({...o})),s.availableInstanceIds=this._availableInstanceIds.slice(),s.availableGeometryIds=this._availableGeometryIds.slice(),s.nextIndexStart=this._nextIndexStart,s.nextVertexStart=this._nextVertexStart,s.geometryCount=this._geometryCount,s.maxInstanceCount=this._maxInstanceCount,s.maxVertexCount=this._maxVertexCount,s.maxIndexCount=this._maxIndexCount,s.geometryInitialized=this._geometryInitialized,s.matricesTexture=this._matricesTexture.toJSON(t),s.indirectTexture=this._indirectTexture.toJSON(t),this._colorsTexture!==null&&(s.colorsTexture=this._colorsTexture.toJSON(t)),this.boundingSphere!==null&&(s.boundingSphere=this.boundingSphere.toJSON()),this.boundingBox!==null&&(s.boundingBox=this.boundingBox.toJSON()));function r(o,l){return o[l.uuid]===void 0&&(o[l.uuid]=l.toJSON(t)),l.uuid}if(this.isScene)this.background&&(this.background.isColor?s.background=this.background.toJSON():this.background.isTexture&&(s.background=this.background.toJSON(t).uuid)),this.environment&&this.environment.isTexture&&this.environment.isRenderTargetTexture!==!0&&(s.environment=this.environment.toJSON(t).uuid);else if(this.isMesh||this.isLine||this.isPoints){s.geometry=r(t.geometries,this.geometry);let o=this.geometry.parameters;if(o!==void 0&&o.shapes!==void 0){let l=o.shapes;if(Array.isArray(l))for(let c=0,h=l.length;c<h;c++){let d=l[c];r(t.shapes,d)}else r(t.shapes,l)}}if(this.isSkinnedMesh&&(s.bindMode=this.bindMode,s.bindMatrix=this.bindMatrix.toArray(),this.skeleton!==void 0&&(r(t.skeletons,this.skeleton),s.skeleton=this.skeleton.uuid)),this.material!==void 0)if(Array.isArray(this.material)){let o=[];for(let l=0,c=this.material.length;l<c;l++)o.push(r(t.materials,this.material[l]));s.material=o}else s.material=r(t.materials,this.material);if(this.children.length>0){s.children=[];for(let o=0;o<this.children.length;o++)s.children.push(this.children[o].toJSON(t).object)}if(this.animations.length>0){s.animations=[];for(let o=0;o<this.animations.length;o++){let l=this.animations[o];s.animations.push(r(t.animations,l))}}if(e){let o=a(t.geometries),l=a(t.materials),c=a(t.textures),h=a(t.images),d=a(t.shapes),u=a(t.skeletons),m=a(t.animations),p=a(t.nodes);o.length>0&&(n.geometries=o),l.length>0&&(n.materials=l),c.length>0&&(n.textures=c),h.length>0&&(n.images=h),d.length>0&&(n.shapes=d),u.length>0&&(n.skeletons=u),m.length>0&&(n.animations=m),p.length>0&&(n.nodes=p)}return n.object=s,n;function a(o){let l=[];for(let c in o){let h=o[c];delete h.metadata,l.push(h)}return l}}clone(t){return new this.constructor().copy(this,t)}copy(t,e=!0){if(this.name=t.name,this.up.copy(t.up),this.position.copy(t.position),this.rotation.order=t.rotation.order,this.quaternion.copy(t.quaternion),this.scale.copy(t.scale),this.pivot=t.pivot!==null?t.pivot.clone():null,this.matrix.copy(t.matrix),this.matrixWorld.copy(t.matrixWorld),this.matrixAutoUpdate=t.matrixAutoUpdate,this.matrixWorldAutoUpdate=t.matrixWorldAutoUpdate,this.matrixWorldNeedsUpdate=t.matrixWorldNeedsUpdate,this.layers.mask=t.layers.mask,this.visible=t.visible,this.castShadow=t.castShadow,this.receiveShadow=t.receiveShadow,this.frustumCulled=t.frustumCulled,this.renderOrder=t.renderOrder,this.static=t.static,this.animations=t.animations.slice(),this.userData=JSON.parse(JSON.stringify(t.userData)),e===!0)for(let n=0;n<t.children.length;n++){let s=t.children[n];this.add(s.clone())}return this}dispose(){this.dispatchEvent({type:"dispose"})}};Ie.DEFAULT_UP=new O(0,1,0);Ie.DEFAULT_MATRIX_AUTO_UPDATE=!0;Ie.DEFAULT_MATRIX_WORLD_AUTO_UPDATE=!0;var Cn=class extends Ie{constructor(){super(),this.isGroup=!0,this.type="Group"}},gp={type:"move"},Ms=class{constructor(){this._targetRay=null,this._grip=null,this._hand=null}getHandSpace(){return this._hand===null&&(this._hand=new Cn,this._hand.matrixAutoUpdate=!1,this._hand.visible=!1,this._hand.joints={},this._hand.inputState={pinching:!1}),this._hand}getTargetRaySpace(){return this._targetRay===null&&(this._targetRay=new Cn,this._targetRay.matrixAutoUpdate=!1,this._targetRay.visible=!1,this._targetRay.hasLinearVelocity=!1,this._targetRay.linearVelocity=new O,this._targetRay.hasAngularVelocity=!1,this._targetRay.angularVelocity=new O),this._targetRay}getGripSpace(){return this._grip===null&&(this._grip=new Cn,this._grip.matrixAutoUpdate=!1,this._grip.visible=!1,this._grip.hasLinearVelocity=!1,this._grip.linearVelocity=new O,this._grip.hasAngularVelocity=!1,this._grip.angularVelocity=new O,this._grip.eventsEnabled=!1),this._grip}dispatchEvent(t){return this._targetRay!==null&&this._targetRay.dispatchEvent(t),this._grip!==null&&this._grip.dispatchEvent(t),this._hand!==null&&this._hand.dispatchEvent(t),this}connect(t){if(t&&t.hand){let e=this._hand;if(e)for(let n of t.hand.values())this._getHandJoint(e,n)}return this.dispatchEvent({type:"connected",data:t}),this}disconnect(t){return this.dispatchEvent({type:"disconnected",data:t}),this._targetRay!==null&&(this._targetRay.visible=!1),this._grip!==null&&(this._grip.visible=!1),this._hand!==null&&(this._hand.visible=!1),this}update(t,e,n){let s=null,r=null,a=null,o=this._targetRay,l=this._grip,c=this._hand;if(t&&e.session.visibilityState!=="visible-blurred"){if(c&&t.hand){a=!0;for(let x of t.hand.values()){let f=e.getJointPose(x,n),_=this._getHandJoint(c,x);f!==null&&(_.matrix.fromArray(f.transform.matrix),_.matrix.decompose(_.position,_.quaternion,_.scale),_.matrixWorldNeedsUpdate=!0,_.jointRadius=f.radius),_.visible=f!==null}let h=c.joints["index-finger-tip"],d=c.joints["thumb-tip"],u=h.position.distanceTo(d.position),m=.02,p=.005;c.inputState.pinching&&u>m+p?(c.inputState.pinching=!1,this.dispatchEvent({type:"pinchend",handedness:t.handedness,target:this})):!c.inputState.pinching&&u<=m-p&&(c.inputState.pinching=!0,this.dispatchEvent({type:"pinchstart",handedness:t.handedness,target:this}))}else l!==null&&t.gripSpace&&(r=e.getPose(t.gripSpace,n),r!==null&&(l.matrix.fromArray(r.transform.matrix),l.matrix.decompose(l.position,l.quaternion,l.scale),l.matrixWorldNeedsUpdate=!0,r.linearVelocity?(l.hasLinearVelocity=!0,l.linearVelocity.copy(r.linearVelocity)):l.hasLinearVelocity=!1,r.angularVelocity?(l.hasAngularVelocity=!0,l.angularVelocity.copy(r.angularVelocity)):l.hasAngularVelocity=!1,l.eventsEnabled&&l.dispatchEvent({type:"gripUpdated",data:t,target:this})));o!==null&&(s=e.getPose(t.targetRaySpace,n),s===null&&r!==null&&(s=r),s!==null&&(o.matrix.fromArray(s.transform.matrix),o.matrix.decompose(o.position,o.quaternion,o.scale),o.matrixWorldNeedsUpdate=!0,s.linearVelocity?(o.hasLinearVelocity=!0,o.linearVelocity.copy(s.linearVelocity)):o.hasLinearVelocity=!1,s.angularVelocity?(o.hasAngularVelocity=!0,o.angularVelocity.copy(s.angularVelocity)):o.hasAngularVelocity=!1,this.dispatchEvent(gp)))}return o!==null&&(o.visible=s!==null),l!==null&&(l.visible=r!==null),c!==null&&(c.visible=a!==null),this}_getHandJoint(t,e){if(t.joints[e.jointName]===void 0){let n=new Cn;n.matrixAutoUpdate=!1,n.visible=!1,t.joints[e.jointName]=n,t.add(n)}return t.joints[e.jointName]}},Hu={aliceblue:15792383,antiquewhite:16444375,aqua:65535,aquamarine:8388564,azure:15794175,beige:16119260,bisque:16770244,black:0,blanchedalmond:16772045,blue:255,blueviolet:9055202,brown:10824234,burlywood:14596231,cadetblue:6266528,chartreuse:8388352,chocolate:13789470,coral:16744272,cornflowerblue:6591981,cornsilk:16775388,crimson:14423100,cyan:65535,darkblue:139,darkcyan:35723,darkgoldenrod:12092939,darkgray:11119017,darkgreen:25600,darkgrey:11119017,darkkhaki:12433259,darkmagenta:9109643,darkolivegreen:5597999,darkorange:16747520,darkorchid:10040012,darkred:9109504,darksalmon:15308410,darkseagreen:9419919,darkslateblue:4734347,darkslategray:3100495,darkslategrey:3100495,darkturquoise:52945,darkviolet:9699539,deeppink:16716947,deepskyblue:49151,dimgray:6908265,dimgrey:6908265,dodgerblue:2003199,firebrick:11674146,floralwhite:16775920,forestgreen:2263842,fuchsia:16711935,gainsboro:14474460,ghostwhite:16316671,gold:16766720,goldenrod:14329120,gray:8421504,green:32768,greenyellow:11403055,grey:8421504,honeydew:15794160,hotpink:16738740,indianred:13458524,indigo:4915330,ivory:16777200,khaki:15787660,lavender:15132410,lavenderblush:16773365,lawngreen:8190976,lemonchiffon:16775885,lightblue:11393254,lightcoral:15761536,lightcyan:14745599,lightgoldenrodyellow:16448210,lightgray:13882323,lightgreen:9498256,lightgrey:13882323,lightpink:16758465,lightsalmon:16752762,lightseagreen:2142890,lightskyblue:8900346,lightslategray:7833753,lightslategrey:7833753,lightsteelblue:11584734,lightyellow:16777184,lime:65280,limegreen:3329330,linen:16445670,magenta:16711935,maroon:8388608,mediumaquamarine:6737322,mediumblue:205,mediumorchid:12211667,mediumpurple:9662683,mediumseagreen:3978097,mediumslateblue:8087790,mediumspringgreen:64154,mediumturquoise:4772300,mediumvioletred:13047173,midnightblue:1644912,mintcream:16121850,mistyrose:16770273,moccasin:16770229,navajowhite:16768685,navy:128,oldlace:16643558,olive:8421376,olivedrab:7048739,orange:16753920,orangered:16729344,orchid:14315734,palegoldenrod:15657130,palegreen:10025880,paleturquoise:11529966,palevioletred:14381203,papayawhip:16773077,peachpuff:16767673,peru:13468991,pink:16761035,plum:14524637,powderblue:11591910,purple:8388736,rebeccapurple:6697881,red:16711680,rosybrown:12357519,royalblue:4286945,saddlebrown:9127187,salmon:16416882,sandybrown:16032864,seagreen:3050327,seashell:16774638,sienna:10506797,silver:12632256,skyblue:8900331,slateblue:6970061,slategray:7372944,slategrey:7372944,snow:16775930,springgreen:65407,steelblue:4620980,tan:13808780,teal:32896,thistle:14204888,tomato:16737095,turquoise:4251856,violet:15631086,wheat:16113331,white:16777215,whitesmoke:16119285,yellow:16776960,yellowgreen:10145074},fi={h:0,s:0,l:0},Kr={h:0,s:0,l:0};function Ml(i,t,e){return e<0&&(e+=1),e>1&&(e-=1),e<1/6?i+(t-i)*6*e:e<1/2?t:e<2/3?i+(t-i)*6*(2/3-e):i}var Ht=class{constructor(t,e,n){return this.isColor=!0,this.r=1,this.g=1,this.b=1,this.set(t,e,n)}set(t,e,n){if(e===void 0&&n===void 0){let s=t;s&&s.isColor?this.copy(s):typeof s=="number"?this.setHex(s):typeof s=="string"&&this.setStyle(s)}else this.setRGB(t,e,n);return this}setScalar(t){return this.r=t,this.g=t,this.b=t,this}setHex(t,e=hn){return t=Math.floor(t),this.r=(t>>16&255)/255,this.g=(t>>8&255)/255,this.b=(t&255)/255,Zt.colorSpaceToWorking(this,e),this}setRGB(t,e,n,s=Zt.workingColorSpace){return this.r=t,this.g=e,this.b=n,Zt.colorSpaceToWorking(this,s),this}setHSL(t,e,n,s=Zt.workingColorSpace){if(t=yc(t,1),e=Wt(e,0,1),n=Wt(n,0,1),e===0)this.r=this.g=this.b=n;else{let r=n<=.5?n*(1+e):n+e-n*e,a=2*n-r;this.r=Ml(a,r,t+1/3),this.g=Ml(a,r,t),this.b=Ml(a,r,t-1/3)}return Zt.colorSpaceToWorking(this,s),this}setStyle(t,e=hn){function n(r){r!==void 0&&parseFloat(r)<1&&Ut("Color: Alpha component of "+t+" will be ignored.")}let s;if(s=/^(\w+)\(([^\)]*)\)/.exec(t)){let r,a=s[1],o=s[2];switch(a){case"rgb":case"rgba":if(r=/^\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*(?:,\s*(\d+(?:\.\d+)?|\.\d+)\s*)?$/.exec(o))return n(r[4]),this.setRGB(Math.min(255,parseInt(r[1],10))/255,Math.min(255,parseInt(r[2],10))/255,Math.min(255,parseInt(r[3],10))/255,e);if(r=/^\s*(\d+(?:\.\d+)?|\.\d+)\%\s*,\s*(\d+(?:\.\d+)?|\.\d+)\%\s*,\s*(\d+(?:\.\d+)?|\.\d+)\%\s*(?:,\s*(\d+(?:\.\d+)?|\.\d+)\s*)?$/.exec(o))return n(r[4]),this.setRGB(Math.min(100,parseFloat(r[1]))/100,Math.min(100,parseFloat(r[2]))/100,Math.min(100,parseFloat(r[3]))/100,e);break;case"hsl":case"hsla":if(r=/^\s*([+-]?(?:\d+(?:\.\d+)?|\.\d+))\s*,\s*(\d+(?:\.\d+)?|\.\d+)\%\s*,\s*(\d+(?:\.\d+)?|\.\d+)\%\s*(?:,\s*(\d+(?:\.\d+)?|\.\d+)\s*)?$/.exec(o))return n(r[4]),this.setHSL(parseFloat(r[1])/360,parseFloat(r[2])/100,parseFloat(r[3])/100,e);break;default:Ut("Color: Unknown color model "+t)}}else if(s=/^\#([A-Fa-f\d]+)$/.exec(t)){let r=s[1],a=r.length;if(a===3)return this.setRGB(parseInt(r.charAt(0),16)/15,parseInt(r.charAt(1),16)/15,parseInt(r.charAt(2),16)/15,e);if(a===6)return this.setHex(parseInt(r,16),e);Ut("Color: Invalid hex color "+t)}else if(t&&t.length>0)return this.setColorName(t,e);return this}setColorName(t,e=hn){let n=Hu[t.toLowerCase()];return n!==void 0?this.setHex(n,e):Ut("Color: Unknown color "+t),this}clone(){return new this.constructor(this.r,this.g,this.b)}copy(t){return this.r=t.r,this.g=t.g,this.b=t.b,this}copySRGBToLinear(t){return this.r=ti(t.r),this.g=ti(t.g),this.b=ti(t.b),this}copyLinearToSRGB(t){return this.r=gs(t.r),this.g=gs(t.g),this.b=gs(t.b),this}convertSRGBToLinear(){return this.copySRGBToLinear(this),this}convertLinearToSRGB(){return this.copyLinearToSRGB(this),this}getHex(t=hn){return Zt.workingToColorSpace(Ze.copy(this),t),Math.round(Wt(Ze.r*255,0,255))*65536+Math.round(Wt(Ze.g*255,0,255))*256+Math.round(Wt(Ze.b*255,0,255))}getHexString(t=hn){return("000000"+this.getHex(t).toString(16)).slice(-6)}getHSL(t,e=Zt.workingColorSpace){Zt.workingToColorSpace(Ze.copy(this),e);let n=Ze.r,s=Ze.g,r=Ze.b,a=Math.max(n,s,r),o=Math.min(n,s,r),l,c,h=(o+a)/2;if(o===a)l=0,c=0;else{let d=a-o;switch(c=h<=.5?d/(a+o):d/(2-a-o),a){case n:l=(s-r)/d+(s<r?6:0);break;case s:l=(r-n)/d+2;break;case r:l=(n-s)/d+4;break}l/=6}return t.h=l,t.s=c,t.l=h,t}getRGB(t,e=Zt.workingColorSpace){return Zt.workingToColorSpace(Ze.copy(this),e),t.r=Ze.r,t.g=Ze.g,t.b=Ze.b,t}getStyle(t=hn){Zt.workingToColorSpace(Ze.copy(this),t);let e=Ze.r,n=Ze.g,s=Ze.b;return t!==hn?`color(${t} ${e.toFixed(3)} ${n.toFixed(3)} ${s.toFixed(3)})`:`rgb(${Math.round(e*255)},${Math.round(n*255)},${Math.round(s*255)})`}offsetHSL(t,e,n){return this.getHSL(fi),this.setHSL(fi.h+t,fi.s+e,fi.l+n)}add(t){return this.r+=t.r,this.g+=t.g,this.b+=t.b,this}addColors(t,e){return this.r=t.r+e.r,this.g=t.g+e.g,this.b=t.b+e.b,this}addScalar(t){return this.r+=t,this.g+=t,this.b+=t,this}sub(t){return this.r=Math.max(0,this.r-t.r),this.g=Math.max(0,this.g-t.g),this.b=Math.max(0,this.b-t.b),this}multiply(t){return this.r*=t.r,this.g*=t.g,this.b*=t.b,this}multiplyScalar(t){return this.r*=t,this.g*=t,this.b*=t,this}lerp(t,e){return this.r+=(t.r-this.r)*e,this.g+=(t.g-this.g)*e,this.b+=(t.b-this.b)*e,this}lerpColors(t,e,n){return this.r=t.r+(e.r-t.r)*n,this.g=t.g+(e.g-t.g)*n,this.b=t.b+(e.b-t.b)*n,this}lerpHSL(t,e){this.getHSL(fi),t.getHSL(Kr);let n=Ks(fi.h,Kr.h,e),s=Ks(fi.s,Kr.s,e),r=Ks(fi.l,Kr.l,e);return this.setHSL(n,s,r),this}setFromVector3(t){return this.r=t.x,this.g=t.y,this.b=t.z,this}applyMatrix3(t){let e=this.r,n=this.g,s=this.b,r=t.elements;return this.r=r[0]*e+r[3]*n+r[6]*s,this.g=r[1]*e+r[4]*n+r[7]*s,this.b=r[2]*e+r[5]*n+r[8]*s,this}equals(t){return t.r===this.r&&t.g===this.g&&t.b===this.b}fromArray(t,e=0){return this.r=t[e],this.g=t[e+1],this.b=t[e+2],this}toArray(t=[],e=0){return t[e]=this.r,t[e+1]=this.g,t[e+2]=this.b,t}fromBufferAttribute(t,e){return this.r=t.getX(e),this.g=t.getY(e),this.b=t.getZ(e),this}toJSON(){return this.getHex()}*[Symbol.iterator](){yield this.r,yield this.g,yield this.b}},Ze=new Ht;Ht.NAMES=Hu;var Vi=class extends Ie{constructor(){super(),this.isScene=!0,this.type="Scene",this.background=null,this.environment=null,this.fog=null,this.backgroundBlurriness=0,this.backgroundIntensity=1,this.backgroundRotation=new kn,this.environmentIntensity=1,this.environmentRotation=new kn,this.overrideMaterial=null,typeof __THREE_DEVTOOLS__<"u"&&__THREE_DEVTOOLS__.dispatchEvent(new CustomEvent("observe",{detail:this}))}copy(t,e){return super.copy(t,e),this.background=t.background!==null?t.background.clone():null,this.environment=t.environment!==null?t.environment.clone():null,this.fog=t.fog!==null?t.fog.clone():null,this.backgroundBlurriness=t.backgroundBlurriness,this.backgroundIntensity=t.backgroundIntensity,this.backgroundRotation.copy(t.backgroundRotation),this.environmentIntensity=t.environmentIntensity,this.environmentRotation.copy(t.environmentRotation),this.overrideMaterial=t.overrideMaterial!==null?t.overrideMaterial.clone():null,this.matrixAutoUpdate=t.matrixAutoUpdate,this}toJSON(t){let e=super.toJSON(t);return this.fog!==null&&(e.object.fog=this.fog.toJSON()),e.object.backgroundBlurriness=this.backgroundBlurriness,e.object.backgroundIntensity=this.backgroundIntensity,e.object.backgroundRotation=this.backgroundRotation.toArray(),e.object.environmentIntensity=this.environmentIntensity,e.object.environmentRotation=this.environmentRotation.toArray(),e}},An=new O,Jn=new O,wl=new O,jn=new O,ss=new O,rs=new O,Uh=new O,El=new O,Al=new O,Tl=new O,Cl=new re,Rl=new re,Pl=new re,_i=class i{constructor(t=new O,e=new O,n=new O){this.a=t,this.b=e,this.c=n}static getNormal(t,e,n,s){s.subVectors(n,e),An.subVectors(t,e),s.cross(An);let r=s.lengthSq();return r>0?s.multiplyScalar(1/Math.sqrt(r)):s.set(0,0,0)}static getBarycoord(t,e,n,s,r){An.subVectors(s,e),Jn.subVectors(n,e),wl.subVectors(t,e);let a=An.dot(An),o=An.dot(Jn),l=An.dot(wl),c=Jn.dot(Jn),h=Jn.dot(wl),d=a*c-o*o;if(d===0)return r.set(0,0,0),null;let u=1/d,m=(c*l-o*h)*u,p=(a*h-o*l)*u;return r.set(1-m-p,p,m)}static containsPoint(t,e,n,s){return this.getBarycoord(t,e,n,s,jn)===null?!1:jn.x>=0&&jn.y>=0&&jn.x+jn.y<=1}static getInterpolation(t,e,n,s,r,a,o,l){return this.getBarycoord(t,e,n,s,jn)===null?(l.x=0,l.y=0,"z"in l&&(l.z=0),"w"in l&&(l.w=0),null):(l.setScalar(0),l.addScaledVector(r,jn.x),l.addScaledVector(a,jn.y),l.addScaledVector(o,jn.z),l)}static getInterpolatedAttribute(t,e,n,s,r,a){return Cl.setScalar(0),Rl.setScalar(0),Pl.setScalar(0),Cl.fromBufferAttribute(t,e),Rl.fromBufferAttribute(t,n),Pl.fromBufferAttribute(t,s),a.setScalar(0),a.addScaledVector(Cl,r.x),a.addScaledVector(Rl,r.y),a.addScaledVector(Pl,r.z),a}static isFrontFacing(t,e,n,s){return An.subVectors(n,e),Jn.subVectors(t,e),An.cross(Jn).dot(s)<0}set(t,e,n){return this.a.copy(t),this.b.copy(e),this.c.copy(n),this}setFromPointsAndIndices(t,e,n,s){return this.a.copy(t[e]),this.b.copy(t[n]),this.c.copy(t[s]),this}setFromAttributeAndIndices(t,e,n,s){return this.a.fromBufferAttribute(t,e),this.b.fromBufferAttribute(t,n),this.c.fromBufferAttribute(t,s),this}clone(){return new this.constructor().copy(this)}copy(t){return this.a.copy(t.a),this.b.copy(t.b),this.c.copy(t.c),this}getArea(){return An.subVectors(this.c,this.b),Jn.subVectors(this.a,this.b),An.cross(Jn).length()*.5}getMidpoint(t){return t.addVectors(this.a,this.b).add(this.c).multiplyScalar(1/3)}getNormal(t){return i.getNormal(this.a,this.b,this.c,t)}getPlane(t){return t.setFromCoplanarPoints(this.a,this.b,this.c)}getBarycoord(t,e){return i.getBarycoord(t,this.a,this.b,this.c,e)}getInterpolation(t,e,n,s,r){return i.getInterpolation(t,this.a,this.b,this.c,e,n,s,r)}containsPoint(t){return i.containsPoint(t,this.a,this.b,this.c)}isFrontFacing(t){return i.isFrontFacing(this.a,this.b,this.c,t)}intersectsBox(t){return t.intersectsTriangle(this)}closestPointToPoint(t,e){let n=this.a,s=this.b,r=this.c,a,o;ss.subVectors(s,n),rs.subVectors(r,n),El.subVectors(t,n);let l=ss.dot(El),c=rs.dot(El);if(l<=0&&c<=0)return e.copy(n);Al.subVectors(t,s);let h=ss.dot(Al),d=rs.dot(Al);if(h>=0&&d<=h)return e.copy(s);let u=l*d-h*c;if(u<=0&&l>=0&&h<=0&&l-h>0)return a=l/(l-h),e.copy(n).addScaledVector(ss,a);Tl.subVectors(t,r);let m=ss.dot(Tl),p=rs.dot(Tl);if(p>=0&&m<=p)return e.copy(r);let x=m*c-l*p;if(x<=0&&c>=0&&p<=0)return o=c/(c-p),e.copy(n).addScaledVector(rs,o);let f=h*p-m*d;if(f<=0&&d-h>=0&&m-p>=0)return Uh.subVectors(r,s),o=(d-h)/(d-h+(m-p)),e.copy(s).addScaledVector(Uh,o);let _=1/(f+x+u);return a=x*_,o=u*_,e.copy(n).addScaledVector(ss,a).addScaledVector(rs,o)}equals(t){return t.a.equals(this.a)&&t.b.equals(this.b)&&t.c.equals(this.c)}},_e=class{constructor(t=new O(1/0,1/0,1/0),e=new O(-1/0,-1/0,-1/0)){this.isBox3=!0,this.min=t,this.max=e}set(t,e){return this.min.copy(t),this.max.copy(e),this}setFromArray(t){this.makeEmpty();for(let e=0,n=t.length;e<n;e+=3)this.expandByPoint(Tn.fromArray(t,e));return this}setFromBufferAttribute(t){this.makeEmpty();for(let e=0,n=t.count;e<n;e++)this.expandByPoint(Tn.fromBufferAttribute(t,e));return this}setFromPoints(t){this.makeEmpty();for(let e=0,n=t.length;e<n;e++)this.expandByPoint(t[e]);return this}setFromCenterAndSize(t,e){let n=Tn.copy(e).multiplyScalar(.5);return this.min.copy(t).sub(n),this.max.copy(t).add(n),this}setFromObject(t,e=!1){return this.makeEmpty(),this.expandByObject(t,e)}clone(){return new this.constructor().copy(this)}copy(t){return this.min.copy(t.min),this.max.copy(t.max),this}makeEmpty(){return this.min.x=this.min.y=this.min.z=1/0,this.max.x=this.max.y=this.max.z=-1/0,this}isEmpty(){return this.max.x<this.min.x||this.max.y<this.min.y||this.max.z<this.min.z}getCenter(t){return this.isEmpty()?t.set(0,0,0):t.addVectors(this.min,this.max).multiplyScalar(.5)}getSize(t){return this.isEmpty()?t.set(0,0,0):t.subVectors(this.max,this.min)}expandByPoint(t){return this.min.min(t),this.max.max(t),this}expandByVector(t){return this.min.sub(t),this.max.add(t),this}expandByScalar(t){return this.min.addScalar(-t),this.max.addScalar(t),this}expandByObject(t,e=!1){t.updateWorldMatrix(!1,!1);let n=t.geometry;if(n!==void 0){let r=n.getAttribute("position");if(e===!0&&r!==void 0&&t.isInstancedMesh!==!0&&t.isBatchedMesh!==!0)for(let a=0,o=r.count;a<o;a++)t.isMesh===!0?t.getVertexPosition(a,Tn):Tn.fromBufferAttribute(r,a),Tn.applyMatrix4(t.matrixWorld),this.expandByPoint(Tn);else t.boundingBox!==void 0?(t.boundingBox===null&&t.computeBoundingBox(),Qr.copy(t.boundingBox)):(n.boundingBox===null&&n.computeBoundingBox(),Qr.copy(n.boundingBox)),Qr.applyMatrix4(t.matrixWorld),this.union(Qr)}let s=t.children;for(let r=0,a=s.length;r<a;r++)this.expandByObject(s[r],e);return this}containsPoint(t){return t.x>=this.min.x&&t.x<=this.max.x&&t.y>=this.min.y&&t.y<=this.max.y&&t.z>=this.min.z&&t.z<=this.max.z}containsBox(t){return this.min.x<=t.min.x&&t.max.x<=this.max.x&&this.min.y<=t.min.y&&t.max.y<=this.max.y&&this.min.z<=t.min.z&&t.max.z<=this.max.z}getParameter(t,e){return e.set((t.x-this.min.x)/(this.max.x-this.min.x),(t.y-this.min.y)/(this.max.y-this.min.y),(t.z-this.min.z)/(this.max.z-this.min.z))}intersectsBox(t){return t.max.x>=this.min.x&&t.min.x<=this.max.x&&t.max.y>=this.min.y&&t.min.y<=this.max.y&&t.max.z>=this.min.z&&t.min.z<=this.max.z}intersectsSphere(t){return this.clampPoint(t.center,Tn),Tn.distanceToSquared(t.center)<=t.radius*t.radius}intersectsPlane(t){let e,n;return t.normal.x>0?(e=t.normal.x*this.min.x,n=t.normal.x*this.max.x):(e=t.normal.x*this.max.x,n=t.normal.x*this.min.x),t.normal.y>0?(e+=t.normal.y*this.min.y,n+=t.normal.y*this.max.y):(e+=t.normal.y*this.max.y,n+=t.normal.y*this.min.y),t.normal.z>0?(e+=t.normal.z*this.min.z,n+=t.normal.z*this.max.z):(e+=t.normal.z*this.max.z,n+=t.normal.z*this.min.z),e<=-t.constant&&n>=-t.constant}intersectsTriangle(t){if(this.isEmpty())return!1;this.getCenter(Ws),ta.subVectors(this.max,Ws),as.subVectors(t.a,Ws),os.subVectors(t.b,Ws),ls.subVectors(t.c,Ws),pi.subVectors(os,as),mi.subVectors(ls,os),Fi.subVectors(as,ls);let e=[0,-pi.z,pi.y,0,-mi.z,mi.y,0,-Fi.z,Fi.y,pi.z,0,-pi.x,mi.z,0,-mi.x,Fi.z,0,-Fi.x,-pi.y,pi.x,0,-mi.y,mi.x,0,-Fi.y,Fi.x,0];return!Il(e,as,os,ls,ta)||(e=[1,0,0,0,1,0,0,0,1],!Il(e,as,os,ls,ta))?!1:(ea.crossVectors(pi,mi),e=[ea.x,ea.y,ea.z],Il(e,as,os,ls,ta))}clampPoint(t,e){return e.copy(t).clamp(this.min,this.max)}distanceToPoint(t){return this.clampPoint(t,Tn).distanceTo(t)}getBoundingSphere(t){return this.isEmpty()?t.makeEmpty():(this.getCenter(t.center),t.radius=this.getSize(Tn).length()*.5),t}intersect(t){return this.min.max(t.min),this.max.min(t.max),this.isEmpty()&&this.makeEmpty(),this}union(t){return this.min.min(t.min),this.max.max(t.max),this}applyMatrix4(t){return this.isEmpty()?this:(Kn[0].set(this.min.x,this.min.y,this.min.z).applyMatrix4(t),Kn[1].set(this.min.x,this.min.y,this.max.z).applyMatrix4(t),Kn[2].set(this.min.x,this.max.y,this.min.z).applyMatrix4(t),Kn[3].set(this.min.x,this.max.y,this.max.z).applyMatrix4(t),Kn[4].set(this.max.x,this.min.y,this.min.z).applyMatrix4(t),Kn[5].set(this.max.x,this.min.y,this.max.z).applyMatrix4(t),Kn[6].set(this.max.x,this.max.y,this.min.z).applyMatrix4(t),Kn[7].set(this.max.x,this.max.y,this.max.z).applyMatrix4(t),this.setFromPoints(Kn),this)}translate(t){return this.min.add(t),this.max.add(t),this}equals(t){return t.min.equals(this.min)&&t.max.equals(this.max)}toJSON(){return{min:this.min.toArray(),max:this.max.toArray()}}fromJSON(t){return this.min.fromArray(t.min),this.max.fromArray(t.max),this}},Kn=[new O,new O,new O,new O,new O,new O,new O,new O],Tn=new O,Qr=new _e,as=new O,os=new O,ls=new O,pi=new O,mi=new O,Fi=new O,Ws=new O,ta=new O,ea=new O,Oi=new O;function Il(i,t,e,n,s){for(let r=0,a=i.length-3;r<=a;r+=3){Oi.fromArray(i,r);let o=s.x*Math.abs(Oi.x)+s.y*Math.abs(Oi.y)+s.z*Math.abs(Oi.z),l=t.dot(Oi),c=e.dot(Oi),h=n.dot(Oi);if(Math.max(-Math.max(l,c,h),Math.min(l,c,h))>o)return!1}return!0}var Ce=new O,na=new Ft,_p=0,Ae=class extends Rn{constructor(t,e,n=!1){if(super(),Array.isArray(t))throw new TypeError("THREE.BufferAttribute: array should be a Typed Array.");this.isBufferAttribute=!0,Object.defineProperty(this,"id",{value:_p++}),this.name="",this.array=t,this.itemSize=e,this.count=t!==void 0?t.length/e:0,this.normalized=n,this.usage=xc,this.updateRanges=[],this.gpuType=yn,this.version=0,this._normalizationScale=t!==void 0?Wo(t):void 0}onUploadCallback(){}set needsUpdate(t){t===!0&&this.version++}setUsage(t){return this.usage=t,this}addUpdateRange(t,e){this.updateRanges.push({start:t,count:e})}clearUpdateRanges(){this.updateRanges.length=0}copy(t){return this.name=t.name,this.array=new t.array.constructor(t.array),this.itemSize=t.itemSize,this.count=t.count,this.normalized=t.normalized,this.usage=t.usage,this.gpuType=t.gpuType,this._normalizationScale=t._normalizationScale,this}copyAt(t,e,n){t*=this.itemSize,n*=e.itemSize;for(let s=0,r=this.itemSize;s<r;s++)this.array[t+s]=e.array[n+s];return this}copyArray(t){return this.array.set(t),this}applyMatrix3(t){if(this.itemSize===2)for(let e=0,n=this.count;e<n;e++)na.fromBufferAttribute(this,e),na.applyMatrix3(t),this.setXY(e,na.x,na.y);else if(this.itemSize===3)for(let e=0,n=this.count;e<n;e++)Ce.fromBufferAttribute(this,e),Ce.applyMatrix3(t),this.setXYZ(e,Ce.x,Ce.y,Ce.z);return this}applyMatrix4(t){for(let e=0,n=this.count;e<n;e++)Ce.fromBufferAttribute(this,e),Ce.applyMatrix4(t),this.setXYZ(e,Ce.x,Ce.y,Ce.z);return this}applyNormalMatrix(t){for(let e=0,n=this.count;e<n;e++)Ce.fromBufferAttribute(this,e),Ce.applyNormalMatrix(t),this.setXYZ(e,Ce.x,Ce.y,Ce.z);return this}transformDirection(t){for(let e=0,n=this.count;e<n;e++)Ce.fromBufferAttribute(this,e),Ce.transformDirection(t),this.setXYZ(e,Ce.x,Ce.y,Ce.z);return this}set(t,e=0){return this.array.set(t,e),this}getComponent(t,e){let n=this.array[t*this.itemSize+e];return this.normalized&&(n=this._denormalize(n)),n}setComponent(t,e,n){return this.normalized&&(n=this._normalize(n)),this.array[t*this.itemSize+e]=n,this}getX(t){let e=this.array[t*this.itemSize];return this.normalized&&(e=this._denormalize(e)),e}setX(t,e){return this.normalized&&(e=this._normalize(e)),this.array[t*this.itemSize]=e,this}getY(t){let e=this.array[t*this.itemSize+1];return this.normalized&&(e=this._denormalize(e)),e}setY(t,e){return this.normalized&&(e=this._normalize(e)),this.array[t*this.itemSize+1]=e,this}getZ(t){let e=this.array[t*this.itemSize+2];return this.normalized&&(e=this._denormalize(e)),e}setZ(t,e){return this.normalized&&(e=this._normalize(e)),this.array[t*this.itemSize+2]=e,this}getW(t){let e=this.array[t*this.itemSize+3];return this.normalized&&(e=this._denormalize(e)),e}setW(t,e){return this.normalized&&(e=this._normalize(e)),this.array[t*this.itemSize+3]=e,this}setXY(t,e,n){return t*=this.itemSize,this.normalized&&(e=this._normalize(e),n=this._normalize(n)),this.array[t+0]=e,this.array[t+1]=n,this}setXYZ(t,e,n,s){return t*=this.itemSize,this.normalized&&(e=this._normalize(e),n=this._normalize(n),s=this._normalize(s)),this.array[t+0]=e,this.array[t+1]=n,this.array[t+2]=s,this}setXYZW(t,e,n,s,r){return t*=this.itemSize,this.normalized&&(e=this._normalize(e),n=this._normalize(n),s=this._normalize(s),r=this._normalize(r)),this.array[t+0]=e,this.array[t+1]=n,this.array[t+2]=s,this.array[t+3]=r,this}onUpload(t){return this.onUploadCallback=t,this}clone(){return new this.constructor(this.array,this.itemSize).copy(this)}toJSON(){let t={itemSize:this.itemSize,type:this.array.constructor.name,array:Array.from(this.array),normalized:this.normalized};return t.name=this.name,t.usage=this.usage,t.gpuType=this.gpuType,t}dispose(){this.dispatchEvent({type:"dispose"})}_denormalize(t){let e=this._normalizationScale;return e!==void 0?Math.max(t/e,-1):Sc(t,this.array)}_normalize(t){let e=this._normalizationScale;return e!==void 0?Math.round(t*e):Mc(t,this.array)}};var sr=class extends Ae{constructor(t,e,n){super(new Uint16Array(t),e,n)}};var rr=class extends Ae{constructor(t,e,n){super(new Uint32Array(t),e,n)}};var Pe=class extends Ae{constructor(t,e,n){super(new Float32Array(t),e,n)}},xp=new _e,$s=new O,Ll=new O,an=class{constructor(t=new O,e=-1){this.isSphere=!0,this.center=t,this.radius=e}set(t,e){return this.center.copy(t),this.radius=e,this}setFromPoints(t,e){let n=this.center;e!==void 0?n.copy(e):xp.setFromPoints(t).getCenter(n);let s=0;for(let r=0,a=t.length;r<a;r++)s=Math.max(s,n.distanceToSquared(t[r]));return this.radius=Math.sqrt(s),this}copy(t){return this.center.copy(t.center),this.radius=t.radius,this}isEmpty(){return this.radius<0}makeEmpty(){return this.center.set(0,0,0),this.radius=-1,this}containsPoint(t){return t.distanceToSquared(this.center)<=this.radius*this.radius}distanceToPoint(t){return t.distanceTo(this.center)-this.radius}intersectsSphere(t){let e=this.radius+t.radius;return t.center.distanceToSquared(this.center)<=e*e}intersectsBox(t){return t.intersectsSphere(this)}intersectsPlane(t){return Math.abs(t.distanceToPoint(this.center))<=this.radius}clampPoint(t,e){let n=this.center.distanceToSquared(t);return e.copy(t),n>this.radius*this.radius&&(e.sub(this.center).normalize(),e.multiplyScalar(this.radius).add(this.center)),e}getBoundingBox(t){return this.isEmpty()?(t.makeEmpty(),t):(t.set(this.center,this.center),t.expandByScalar(this.radius),t)}applyMatrix4(t){return this.center.applyMatrix4(t),this.radius=this.radius*t.getMaxScaleOnAxis(),this}translate(t){return this.center.add(t),this}expandByPoint(t){if(this.isEmpty())return this.center.copy(t),this.radius=0,this;$s.subVectors(t,this.center);let e=$s.lengthSq();if(e>this.radius*this.radius){let n=Math.sqrt(e),s=(n-this.radius)*.5;this.center.addScaledVector($s,s/n),this.radius+=s}return this}union(t){return t.isEmpty()?this:this.isEmpty()?(this.copy(t),this):(this.center.equals(t.center)===!0?this.radius=Math.max(this.radius,t.radius):(Ll.subVectors(t.center,this.center).setLength(t.radius),this.expandByPoint($s.copy(t.center).add(Ll)),this.expandByPoint($s.copy(t.center).sub(Ll))),this)}equals(t){return t.center.equals(this.center)&&t.radius===this.radius}clone(){return new this.constructor().copy(this)}toJSON(){return{radius:this.radius,center:this.center.toArray()}}fromJSON(t){return this.radius=t.radius,this.center.fromArray(t.center),this}},vp=0,gn=new Jt,Dl=new Ie,cs=new O,cn=new _e,Xs=new _e,Oe=new O,ke=class i extends Rn{constructor(){super(),this.isBufferGeometry=!0,Object.defineProperty(this,"id",{value:vp++}),this.uuid=Ti(),this.name="",this.type="BufferGeometry",this.index=null,this.indirect=null,this.indirectOffset=0,this.attributes={},this.morphAttributes={},this.morphTargetsRelative=!1,this.groups=[],this.boundingBox=null,this.boundingSphere=null,this.drawRange={start:0,count:1/0},this.userData={},this._transformed=!1}getIndex(){return this.index}setIndex(t){return Array.isArray(t)?this.index=new(Wf(t)?rr:sr)(t,1):this.index=t,this}setIndirect(t,e=0){return this.indirect=t,this.indirectOffset=e,this}getIndirect(){return this.indirect}getAttribute(t){return this.attributes[t]}setAttribute(t,e){return this.attributes[t]=e,this}deleteAttribute(t){return delete this.attributes[t],this}hasAttribute(t){return this.attributes[t]!==void 0}addGroup(t,e,n=0){this.groups.push({start:t,count:e,materialIndex:n})}clearGroups(){this.groups=[]}setDrawRange(t,e){this.drawRange.start=t,this.drawRange.count=e}applyMatrix4(t){let e=this.attributes.position;e!==void 0&&(e.applyMatrix4(t),e.needsUpdate=!0);let n=this.attributes.normal;if(n!==void 0){let r=new Vt().getNormalMatrix(t);n.applyNormalMatrix(r),n.needsUpdate=!0}let s=this.attributes.tangent;return s!==void 0&&(s.transformDirection(t),s.needsUpdate=!0),this.boundingBox!==null&&this.computeBoundingBox(),this.boundingSphere!==null&&this.computeBoundingSphere(),this._transformed=!0,this}applyQuaternion(t){return gn.makeRotationFromQuaternion(t),this.applyMatrix4(gn),this}rotateX(t){return gn.makeRotationX(t),this.applyMatrix4(gn),this}rotateY(t){return gn.makeRotationY(t),this.applyMatrix4(gn),this}rotateZ(t){return gn.makeRotationZ(t),this.applyMatrix4(gn),this}translate(t,e,n){return gn.makeTranslation(t,e,n),this.applyMatrix4(gn),this}scale(t,e,n){return gn.makeScale(t,e,n),this.applyMatrix4(gn),this}lookAt(t){return Dl.lookAt(t),Dl.updateMatrix(),this.applyMatrix4(Dl.matrix),this}center(){return this.computeBoundingBox(),this.boundingBox.getCenter(cs).negate(),this.translate(cs.x,cs.y,cs.z),this}setFromPoints(t){let e=this.getAttribute("position");if(e===void 0){let n=[];for(let s=0,r=t.length;s<r;s++){let a=t[s];n.push(a.x,a.y,a.z||0)}this.setAttribute("position",new Pe(n,3))}else{let n=Math.min(t.length,e.count);for(let s=0;s<n;s++){let r=t[s];e.setXYZ(s,r.x,r.y,r.z||0)}t.length>e.count&&Ut("BufferGeometry: Buffer size too small for points data. Use .dispose() and create a new geometry."),e.needsUpdate=!0}return this}computeBoundingBox(){this.boundingBox===null&&(this.boundingBox=new _e);let t=this.attributes.position,e=this.morphAttributes.position;if(t&&t.isGLBufferAttribute){zt("BufferGeometry.computeBoundingBox(): GLBufferAttribute requires a manual bounding box.",this),this.boundingBox.set(new O(-1/0,-1/0,-1/0),new O(1/0,1/0,1/0));return}if(t!==void 0){if(this.boundingBox.setFromBufferAttribute(t),e)for(let n=0,s=e.length;n<s;n++){let r=e[n];cn.setFromBufferAttribute(r),this.morphTargetsRelative?(Oe.addVectors(this.boundingBox.min,cn.min),this.boundingBox.expandByPoint(Oe),Oe.addVectors(this.boundingBox.max,cn.max),this.boundingBox.expandByPoint(Oe)):(this.boundingBox.expandByPoint(cn.min),this.boundingBox.expandByPoint(cn.max))}}else this.boundingBox.makeEmpty();(isNaN(this.boundingBox.min.x)||isNaN(this.boundingBox.min.y)||isNaN(this.boundingBox.min.z))&&zt('BufferGeometry.computeBoundingBox(): Computed min/max have NaN values. The "position" attribute is likely to have NaN values.',this)}computeBoundingSphere(){this.boundingSphere===null&&(this.boundingSphere=new an);let t=this.attributes.position,e=this.morphAttributes.position;if(t&&t.isGLBufferAttribute){zt("BufferGeometry.computeBoundingSphere(): GLBufferAttribute requires a manual bounding sphere.",this),this.boundingSphere.set(new O,1/0);return}if(t){let n=this.boundingSphere.center;if(cn.setFromBufferAttribute(t),e)for(let r=0,a=e.length;r<a;r++){let o=e[r];Xs.setFromBufferAttribute(o),this.morphTargetsRelative?(Oe.addVectors(cn.min,Xs.min),cn.expandByPoint(Oe),Oe.addVectors(cn.max,Xs.max),cn.expandByPoint(Oe)):(cn.expandByPoint(Xs.min),cn.expandByPoint(Xs.max))}cn.getCenter(n);let s=0;for(let r=0,a=t.count;r<a;r++)Oe.fromBufferAttribute(t,r),s=Math.max(s,n.distanceToSquared(Oe));if(e)for(let r=0,a=e.length;r<a;r++){let o=e[r],l=this.morphTargetsRelative;for(let c=0,h=o.count;c<h;c++)Oe.fromBufferAttribute(o,c),l&&(cs.fromBufferAttribute(t,c),Oe.add(cs)),s=Math.max(s,n.distanceToSquared(Oe))}this.boundingSphere.radius=Math.sqrt(s),isNaN(this.boundingSphere.radius)&&zt('BufferGeometry.computeBoundingSphere(): Computed radius is NaN. The "position" attribute is likely to have NaN values.',this)}}computeTangents(){let t=this.index,e=this.attributes;if(t===null||e.position===void 0||e.normal===void 0||e.uv===void 0){zt("BufferGeometry: .computeTangents() failed. Missing required attributes (index, position, normal or uv)");return}let n=e.position,s=e.normal,r=e.uv,a=this.getAttribute("tangent");(a===void 0||a.count!==n.count)&&(a=new Ae(new Float32Array(4*n.count),4),this.setAttribute("tangent",a));let o=[],l=[],c=new Uint8Array(n.count);for(let D=0;D<n.count;D++)o[D]=new O,l[D]=new O;let h=new O,d=new O,u=new O,m=new Ft,p=new Ft,x=new Ft,f=new O,_=new O;function y(D,E,P){c[D]=c[E]=c[P]=1,h.fromBufferAttribute(n,D),d.fromBufferAttribute(n,E),u.fromBufferAttribute(n,P),m.fromBufferAttribute(r,D),p.fromBufferAttribute(r,E),x.fromBufferAttribute(r,P),d.sub(h),u.sub(h),p.sub(m),x.sub(m);let I=1/(p.x*x.y-x.x*p.y);isFinite(I)&&(f.copy(d).multiplyScalar(x.y).addScaledVector(u,-p.y).multiplyScalar(I),_.copy(u).multiplyScalar(p.x).addScaledVector(d,-x.x).multiplyScalar(I),o[D].add(f),o[E].add(f),o[P].add(f),l[D].add(_),l[E].add(_),l[P].add(_))}let w=this.groups;w.length===0&&(w=[{start:0,count:t.count}]);for(let D=0,E=w.length;D<E;++D){let P=w[D],I=P.start,F=P.count;for(let L=I,V=I+F;L<V;L+=3)y(t.getX(L+0),t.getX(L+1),t.getX(L+2))}let M=new O,A=new O,C=new O,v=new O;function b(D){C.fromBufferAttribute(s,D),v.copy(C);let E=o[D];M.copy(E),M.sub(C.multiplyScalar(C.dot(E))).normalize(),A.crossVectors(v,E);let I=A.dot(l[D])<0?-1:1;a.setXYZW(D,M.x,M.y,M.z,I)}for(let D=0,E=n.count;D<E;++D)c[D]&&b(D);this._transformed=!0}computeVertexNormals(){let t=this.index,e=this.getAttribute("position");if(e!==void 0){let n=this.getAttribute("normal");if(n===void 0||n.count!==e.count)n=new Ae(new Float32Array(e.count*3),3),this.setAttribute("normal",n);else for(let u=0,m=n.count;u<m;u++)n.setXYZ(u,0,0,0);let s=new O,r=new O,a=new O,o=new O,l=new O,c=new O,h=new O,d=new O;if(t)for(let u=0,m=t.count;u<m;u+=3){let p=t.getX(u+0),x=t.getX(u+1),f=t.getX(u+2);s.fromBufferAttribute(e,p),r.fromBufferAttribute(e,x),a.fromBufferAttribute(e,f),h.subVectors(a,r),d.subVectors(s,r),h.cross(d),o.fromBufferAttribute(n,p),l.fromBufferAttribute(n,x),c.fromBufferAttribute(n,f),o.add(h),l.add(h),c.add(h),n.setXYZ(p,o.x,o.y,o.z),n.setXYZ(x,l.x,l.y,l.z),n.setXYZ(f,c.x,c.y,c.z)}else for(let u=0,m=e.count;u<m;u+=3)s.fromBufferAttribute(e,u+0),r.fromBufferAttribute(e,u+1),a.fromBufferAttribute(e,u+2),h.subVectors(a,r),d.subVectors(s,r),h.cross(d),n.setXYZ(u+0,h.x,h.y,h.z),n.setXYZ(u+1,h.x,h.y,h.z),n.setXYZ(u+2,h.x,h.y,h.z);this.normalizeNormals(),n.needsUpdate=!0}}normalizeNormals(){let t=this.attributes.normal;for(let e=0,n=t.count;e<n;e++)Oe.fromBufferAttribute(t,e),Oe.normalize(),t.setXYZ(e,Oe.x,Oe.y,Oe.z)}toNonIndexed(){function t(o,l){let c=o.array,h=o.itemSize,d=o.normalized,u=new c.constructor(l.length*h),m=0,p=0;for(let x=0,f=l.length;x<f;x++){o.isInterleavedBufferAttribute?m=l[x]*o.data.stride+o.offset:m=l[x]*h;for(let _=0;_<h;_++)u[p++]=c[m++]}return new Ae(u,h,d)}if(this.index===null)return Ut("BufferGeometry.toNonIndexed(): BufferGeometry is already non-indexed."),this;let e=new i,n=this.index.array,s=this.attributes;for(let o in s){let l=s[o],c=t(l,n);e.setAttribute(o,c)}let r=this.morphAttributes;for(let o in r){let l=[],c=r[o];for(let h=0,d=c.length;h<d;h++){let u=c[h],m=t(u,n);l.push(m)}e.morphAttributes[o]=l}e.morphTargetsRelative=this.morphTargetsRelative;let a=this.groups;for(let o=0,l=a.length;o<l;o++){let c=a[o];e.addGroup(c.start,c.count,c.materialIndex)}return e}toJSON(){let t={metadata:{version:4.7,type:"BufferGeometry",generator:"BufferGeometry.toJSON"}};if(t.uuid=this.uuid,t.type=this.parameters!==void 0&&this._transformed===!0?"BufferGeometry":this.type,t.name=this.name,Object.keys(this.userData).length>0&&(t.userData=this.userData),this.parameters!==void 0&&this._transformed!==!0){let l=this.parameters;for(let c in l)l[c]!==void 0&&(t[c]=l[c]);return t}t.data={attributes:{}};let e=this.index;e!==null&&(t.data.index={type:e.array.constructor.name,array:Array.prototype.slice.call(e.array)});let n=this.attributes;for(let l in n){let c=n[l];t.data.attributes[l]=c.toJSON(t.data)}let s={},r=!1;for(let l in this.morphAttributes){let c=this.morphAttributes[l],h=[];for(let d=0,u=c.length;d<u;d++){let m=c[d];h.push(m.toJSON(t.data))}h.length>0&&(s[l]=h,r=!0)}r&&(t.data.morphAttributes=s,t.data.morphTargetsRelative=this.morphTargetsRelative);let a=this.groups;a.length>0&&(t.data.groups=JSON.parse(JSON.stringify(a)));let o=this.boundingSphere;return o!==null&&(t.data.boundingSphere=o.toJSON()),t}clone(){return new this.constructor().copy(this)}copy(t){this.index=null,this.attributes={},this.morphAttributes={},this.groups=[],this.boundingBox=null,this.boundingSphere=null;let e={};this.name=t.name;let n=t.index;n!==null&&this.setIndex(n.clone());let s=t.attributes;for(let c in s){let h=s[c];this.setAttribute(c,h.clone(e))}let r=t.morphAttributes;for(let c in r){let h=[],d=r[c];for(let u=0,m=d.length;u<m;u++)h.push(d[u].clone(e));this.morphAttributes[c]=h}this.morphTargetsRelative=t.morphTargetsRelative;let a=t.groups;for(let c=0,h=a.length;c<h;c++){let d=a[c];this.addGroup(d.start,d.count,d.materialIndex)}let o=t.boundingBox;o!==null&&(this.boundingBox=o.clone());let l=t.boundingSphere;return l!==null&&(this.boundingSphere=l.clone()),this.drawRange.start=t.drawRange.start,this.drawRange.count=t.drawRange.count,this.userData=t.userData,this._transformed=t._transformed,this}dispose(){this.dispatchEvent({type:"dispose"})}},Oa=class{constructor(t,e){this.isInterleavedBuffer=!0,this.array=t,this.stride=e,this.count=t!==void 0?t.length/e:0,this.usage=xc,this.updateRanges=[],this.version=0,this.uuid=Ti()}onUploadCallback(){}set needsUpdate(t){t===!0&&this.version++}setUsage(t){return this.usage=t,this}addUpdateRange(t,e){this.updateRanges.push({start:t,count:e})}clearUpdateRanges(){this.updateRanges.length=0}copy(t){return this.array=new t.array.constructor(t.array),this.count=t.count,this.stride=t.stride,this.usage=t.usage,this}copyAt(t,e,n){t*=this.stride,n*=e.stride;for(let s=0,r=this.stride;s<r;s++)this.array[t+s]=e.array[n+s];return this}set(t,e=0){return this.array.set(t,e),this}clone(t){t.arrayBuffers===void 0&&(t.arrayBuffers={});let e=Fh(this.array);t.arrayBuffers[e]===void 0&&(t.arrayBuffers[e]=this.array.slice(0).buffer);let n=new this.array.constructor(t.arrayBuffers[e]),s=new this.constructor(n,this.stride);return s.setUsage(this.usage),s}onUpload(t){return this.onUploadCallback=t,this}toJSON(t){t.arrayBuffers===void 0&&(t.arrayBuffers={});let e=Fh(this.array);t.arrayBuffers[e]===void 0&&(t.arrayBuffers[e]=Array.from(new Uint32Array(this.array.slice(0).buffer)));let n={uuid:this.uuid,buffer:e,type:this.array.constructor.name,stride:this.stride};return n.usage=this.usage,n}};function Fh(i){return i.buffer._uuid===void 0&&(i.buffer._uuid=Ti()),i.byteOffset===0&&i.byteLength===i.buffer.byteLength?i.buffer._uuid:i.buffer._uuid+":"+i.byteOffset+":"+i.byteLength}var tn=new O,Pn=class i{constructor(t,e,n,s=!1){this.isInterleavedBufferAttribute=!0,this.name="",this.data=t,this.itemSize=e,this.offset=n,this.normalized=s,this._normalizationScale=t!==void 0?Wo(t.array):void 0}get count(){return this.data.count}get array(){return this.data.array}set needsUpdate(t){this.data.needsUpdate=t}applyMatrix4(t){for(let e=0,n=this.data.count;e<n;e++)tn.fromBufferAttribute(this,e),tn.applyMatrix4(t),this.setXYZ(e,tn.x,tn.y,tn.z);return this}applyNormalMatrix(t){for(let e=0,n=this.count;e<n;e++)tn.fromBufferAttribute(this,e),tn.applyNormalMatrix(t),this.setXYZ(e,tn.x,tn.y,tn.z);return this}transformDirection(t){for(let e=0,n=this.count;e<n;e++)tn.fromBufferAttribute(this,e),tn.transformDirection(t),this.setXYZ(e,tn.x,tn.y,tn.z);return this}getComponent(t,e){let n=this.array[t*this.data.stride+this.offset+e];return this.normalized&&(n=this._denormalize(n)),n}setComponent(t,e,n){return this.normalized&&(n=this._normalize(n)),this.data.array[t*this.data.stride+this.offset+e]=n,this}setX(t,e){return this.normalized&&(e=this._normalize(e)),this.data.array[t*this.data.stride+this.offset]=e,this}setY(t,e){return this.normalized&&(e=this._normalize(e)),this.data.array[t*this.data.stride+this.offset+1]=e,this}setZ(t,e){return this.normalized&&(e=this._normalize(e)),this.data.array[t*this.data.stride+this.offset+2]=e,this}setW(t,e){return this.normalized&&(e=this._normalize(e)),this.data.array[t*this.data.stride+this.offset+3]=e,this}getX(t){let e=this.data.array[t*this.data.stride+this.offset];return this.normalized&&(e=this._denormalize(e)),e}getY(t){let e=this.data.array[t*this.data.stride+this.offset+1];return this.normalized&&(e=this._denormalize(e)),e}getZ(t){let e=this.data.array[t*this.data.stride+this.offset+2];return this.normalized&&(e=this._denormalize(e)),e}getW(t){let e=this.data.array[t*this.data.stride+this.offset+3];return this.normalized&&(e=this._denormalize(e)),e}setXY(t,e,n){return t=t*this.data.stride+this.offset,this.normalized&&(e=this._normalize(e),n=this._normalize(n)),this.data.array[t+0]=e,this.data.array[t+1]=n,this}setXYZ(t,e,n,s){return t=t*this.data.stride+this.offset,this.normalized&&(e=this._normalize(e),n=this._normalize(n),s=this._normalize(s)),this.data.array[t+0]=e,this.data.array[t+1]=n,this.data.array[t+2]=s,this}setXYZW(t,e,n,s,r){return t=t*this.data.stride+this.offset,this.normalized&&(e=this._normalize(e),n=this._normalize(n),s=this._normalize(s),r=this._normalize(r)),this.data.array[t+0]=e,this.data.array[t+1]=n,this.data.array[t+2]=s,this.data.array[t+3]=r,this}clone(t){if(t===void 0){nr("InterleavedBufferAttribute.clone(): Cloning an interleaved buffer attribute will de-interleave buffer data.");let e=[];for(let n=0;n<this.count;n++){let s=n*this.data.stride+this.offset;for(let r=0;r<this.itemSize;r++)e.push(this.data.array[s+r])}return new Ae(new this.array.constructor(e),this.itemSize,this.normalized)}else return t.interleavedBuffers===void 0&&(t.interleavedBuffers={}),t.interleavedBuffers[this.data.uuid]===void 0&&(t.interleavedBuffers[this.data.uuid]=this.data.clone(t)),new i(t.interleavedBuffers[this.data.uuid],this.itemSize,this.offset,this.normalized)}toJSON(t){if(t===void 0){nr("InterleavedBufferAttribute.toJSON(): Serializing an interleaved buffer attribute will de-interleave buffer data.");let e=[];for(let n=0;n<this.count;n++){let s=n*this.data.stride+this.offset;for(let r=0;r<this.itemSize;r++)e.push(this.data.array[s+r])}return{itemSize:this.itemSize,type:this.array.constructor.name,array:e,normalized:this.normalized}}else return t.interleavedBuffers===void 0&&(t.interleavedBuffers={}),t.interleavedBuffers[this.data.uuid]===void 0&&(t.interleavedBuffers[this.data.uuid]=this.data.toJSON(t)),{isInterleavedBufferAttribute:!0,itemSize:this.itemSize,data:this.data.uuid,offset:this.offset,normalized:this.normalized}}_denormalize(t){let e=this._normalizationScale;return e!==void 0?Math.max(t/e,-1):Sc(t,this.data.array)}_normalize(t){let e=this._normalizationScale;return e!==void 0?Math.round(t*e):Mc(t,this.data.array)}},Nl=new O,yp=new O,bp=new Vt,un=class{constructor(t=new O(1,0,0),e=0){this.isPlane=!0,this.normal=t,this.constant=e}set(t,e){return this.normal.copy(t),this.constant=e,this}setComponents(t,e,n,s){return this.normal.set(t,e,n),this.constant=s,this}setFromNormalAndCoplanarPoint(t,e){return this.normal.copy(t),this.constant=-e.dot(this.normal),this}setFromCoplanarPoints(t,e,n){let s=Nl.subVectors(n,e).cross(yp.subVectors(t,e)).normalize();return this.setFromNormalAndCoplanarPoint(s,t),this}copy(t){return this.normal.copy(t.normal),this.constant=t.constant,this}normalize(){let t=1/this.normal.length();return this.normal.multiplyScalar(t),this.constant*=t,this}negate(){return this.constant*=-1,this.normal.negate(),this}distanceToPoint(t){return this.normal.dot(t)+this.constant}distanceToSphere(t){return this.distanceToPoint(t.center)-t.radius}projectPoint(t,e){return e.copy(t).addScaledVector(this.normal,-this.distanceToPoint(t))}intersectLine(t,e,n=!0){let s=t.delta(Nl),r=this.normal.dot(s);if(r===0)return this.distanceToPoint(t.start)===0?e.copy(t.start):null;let a=-(t.start.dot(this.normal)+this.constant)/r;return n===!0&&(a<0||a>1)?null:e.copy(t.start).addScaledVector(s,a)}intersectsLine(t){let e=this.distanceToPoint(t.start),n=this.distanceToPoint(t.end);return e<0&&n>0||n<0&&e>0}intersectsBox(t){return t.intersectsPlane(this)}intersectsSphere(t){return t.intersectsPlane(this)}coplanarPoint(t){return t.copy(this.normal).multiplyScalar(-this.constant)}applyMatrix4(t,e){let n=e||bp.getNormalMatrix(t),s=this.coplanarPoint(Nl).applyMatrix4(t),r=this.normal.applyMatrix3(n).normalize();return this.constant=-s.dot(r),this}translate(t){return this.constant-=t.dot(this.normal),this}equals(t){return t.normal.equals(this.normal)&&t.constant===this.constant}clone(){return new this.constructor().copy(this)}toJSON(){return{normal:this.normal.toArray(),constant:this.constant}}fromJSON(t){return this.normal.fromArray(t.normal),this.constant=t.constant,this}},Sp=0,In=class extends Rn{constructor(){super(),this.isMaterial=!0,Object.defineProperty(this,"id",{value:Sp++}),this.uuid=Ti(),this.name="",this.type="Material",this.blending=Ps,this.side=Ei,this.vertexColors=!1,this.opacity=1,this.transparent=!1,this.alphaHash=!1,this.blendSrc=tc,this.blendDst=ec,this.blendEquation=Wi,this.blendSrcAlpha=null,this.blendDstAlpha=null,this.blendEquationAlpha=null,this.blendColor=new Ht(0,0,0),this.blendAlpha=0,this.depthFunc=_s,this.depthTest=!0,this.depthWrite=!0,this.stencilWriteMask=255,this.stencilFunc=Lu,this.stencilRef=0,this.stencilFuncMask=255,this.stencilFail=Ma,this.stencilZFail=Ma,this.stencilZPass=Ma,this.stencilWrite=!1,this.clippingPlanes=null,this.clipIntersection=!1,this.clipShadows=!1,this.shadowSide=null,this.colorWrite=!0,this.precision=null,this.polygonOffset=!1,this.polygonOffsetFactor=0,this.polygonOffsetUnits=0,this.dithering=!1,this.alphaToCoverage=!1,this.premultipliedAlpha=!1,this.forceSinglePass=!1,this.allowOverride=!0,this.visible=!0,this.toneMapped=!0,this.userData={},this.version=0,this._alphaTest=0}get alphaTest(){return this._alphaTest}set alphaTest(t){this._alphaTest>0!=t>0&&this.version++,this._alphaTest=t}onBeforeRender(){}onBeforeCompile(){}customProgramCacheKey(){return this.onBeforeCompile.toString()}setValues(t){if(t!==void 0)for(let e in t){let n=t[e];if(n===void 0){Ut(`Material: parameter '${e}' has value of undefined.`);continue}let s=this[e];if(s===void 0){Ut(`Material: '${e}' is not a property of THREE.${this.type}.`);continue}s&&s.isColor?s.set(n):s&&s.isVector2&&n&&n.isVector2||s&&s.isEuler&&n&&n.isEuler||s&&s.isVector3&&n&&n.isVector3?s.copy(n):this[e]=n}}toJSON(t){let e=t===void 0||typeof t=="string";e&&(t={textures:{},images:{}});let n={metadata:{version:4.7,type:"Material",generator:"Material.toJSON"}};n.uuid=this.uuid,n.type=this.type,n.blending=this.blending,n.side=this.side,n.shadowSide=this.shadowSide,n.vertexColors=this.vertexColors,n.opacity=this.opacity,n.transparent=this.transparent,n.blendSrc=this.blendSrc,n.blendDst=this.blendDst,n.blendEquation=this.blendEquation,n.blendSrcAlpha=this.blendSrcAlpha,n.blendDstAlpha=this.blendDstAlpha,n.blendEquationAlpha=this.blendEquationAlpha,n.blendColor=this.blendColor.getHex(),n.blendAlpha=this.blendAlpha,n.depthFunc=this.depthFunc,n.depthTest=this.depthTest,n.depthWrite=this.depthWrite,n.colorWrite=this.colorWrite,n.clipIntersection=this.clipIntersection,n.clipShadows=this.clipShadows,n.stencilWriteMask=this.stencilWriteMask,n.stencilFunc=this.stencilFunc,n.stencilRef=this.stencilRef,n.stencilFuncMask=this.stencilFuncMask,n.stencilFail=this.stencilFail,n.stencilZFail=this.stencilZFail,n.stencilZPass=this.stencilZPass,n.stencilWrite=this.stencilWrite,n.polygonOffset=this.polygonOffset,n.polygonOffsetFactor=this.polygonOffsetFactor,n.polygonOffsetUnits=this.polygonOffsetUnits,n.dithering=this.dithering,n.alphaTest=this.alphaTest,n.alphaHash=this.alphaHash,n.alphaToCoverage=this.alphaToCoverage,n.premultipliedAlpha=this.premultipliedAlpha,n.forceSinglePass=this.forceSinglePass,n.allowOverride=this.allowOverride,n.visible=this.visible,n.toneMapped=this.toneMapped,n.name=this.name,this.color&&this.color.isColor&&(n.color=this.color.getHex()),this.roughness!==void 0&&(n.roughness=this.roughness),this.metalness!==void 0&&(n.metalness=this.metalness),this.sheen!==void 0&&(n.sheen=this.sheen),this.sheenColor&&this.sheenColor.isColor&&(n.sheenColor=this.sheenColor.getHex()),this.sheenRoughness!==void 0&&(n.sheenRoughness=this.sheenRoughness),this.emissive&&this.emissive.isColor&&(n.emissive=this.emissive.getHex()),this.emissiveIntensity!==void 0&&(n.emissiveIntensity=this.emissiveIntensity),this.specular&&this.specular.isColor&&(n.specular=this.specular.getHex()),this.specularIntensity!==void 0&&(n.specularIntensity=this.specularIntensity),this.specularColor&&this.specularColor.isColor&&(n.specularColor=this.specularColor.getHex()),this.shininess!==void 0&&(n.shininess=this.shininess),this.clearcoat!==void 0&&(n.clearcoat=this.clearcoat),this.clearcoatRoughness!==void 0&&(n.clearcoatRoughness=this.clearcoatRoughness),this.diffuseRoughness!==void 0&&(n.diffuseRoughness=this.diffuseRoughness),this.diffuseRoughnessMap&&this.diffuseRoughnessMap.isTexture&&(n.diffuseRoughnessMap=this.diffuseRoughnessMap.toJSON(t).uuid),this.clearcoatMap&&this.clearcoatMap.isTexture&&(n.clearcoatMap=this.clearcoatMap.toJSON(t).uuid),this.clearcoatRoughnessMap&&this.clearcoatRoughnessMap.isTexture&&(n.clearcoatRoughnessMap=this.clearcoatRoughnessMap.toJSON(t).uuid),this.clearcoatNormalMap&&this.clearcoatNormalMap.isTexture&&(n.clearcoatNormalMap=this.clearcoatNormalMap.toJSON(t).uuid,n.clearcoatNormalScale=this.clearcoatNormalScale.toArray()),this.sheenColorMap&&this.sheenColorMap.isTexture&&(n.sheenColorMap=this.sheenColorMap.toJSON(t).uuid),this.sheenRoughnessMap&&this.sheenRoughnessMap.isTexture&&(n.sheenRoughnessMap=this.sheenRoughnessMap.toJSON(t).uuid),this.dispersion!==void 0&&(n.dispersion=this.dispersion),this.retroreflectivity!==void 0&&(n.retroreflectivity=this.retroreflectivity),this.iridescence!==void 0&&(n.iridescence=this.iridescence),this.iridescenceIOR!==void 0&&(n.iridescenceIOR=this.iridescenceIOR),this.iridescenceThicknessMinimum!==void 0&&(n.iridescenceThicknessMinimum=this.iridescenceThicknessMinimum),this.iridescenceThicknessMaximum!==void 0&&(n.iridescenceThicknessMaximum=this.iridescenceThicknessMaximum),this.iridescenceMap&&this.iridescenceMap.isTexture&&(n.iridescenceMap=this.iridescenceMap.toJSON(t).uuid),this.iridescenceThicknessMap&&this.iridescenceThicknessMap.isTexture&&(n.iridescenceThicknessMap=this.iridescenceThicknessMap.toJSON(t).uuid),this.anisotropy!==void 0&&(n.anisotropy=this.anisotropy),this.anisotropyRotation!==void 0&&(n.anisotropyRotation=this.anisotropyRotation),this.anisotropyMap&&this.anisotropyMap.isTexture&&(n.anisotropyMap=this.anisotropyMap.toJSON(t).uuid),this.map&&this.map.isTexture&&(n.map=this.map.toJSON(t).uuid),this.matcap&&this.matcap.isTexture&&(n.matcap=this.matcap.toJSON(t).uuid),this.alphaMap&&this.alphaMap.isTexture&&(n.alphaMap=this.alphaMap.toJSON(t).uuid),this.lightMap&&this.lightMap.isTexture&&(n.lightMap=this.lightMap.toJSON(t).uuid,n.lightMapIntensity=this.lightMapIntensity),this.aoMap&&this.aoMap.isTexture&&(n.aoMap=this.aoMap.toJSON(t).uuid,n.aoMapIntensity=this.aoMapIntensity),this.bumpMap&&this.bumpMap.isTexture&&(n.bumpMap=this.bumpMap.toJSON(t).uuid,n.bumpScale=this.bumpScale),this.normalMap&&this.normalMap.isTexture&&(n.normalMap=this.normalMap.toJSON(t).uuid,n.normalMapType=this.normalMapType,n.normalScale=this.normalScale.toArray()),this.displacementMap&&this.displacementMap.isTexture&&(n.displacementMap=this.displacementMap.toJSON(t).uuid,n.displacementScale=this.displacementScale,n.displacementBias=this.displacementBias),this.roughnessMap&&this.roughnessMap.isTexture&&(n.roughnessMap=this.roughnessMap.toJSON(t).uuid),this.metalnessMap&&this.metalnessMap.isTexture&&(n.metalnessMap=this.metalnessMap.toJSON(t).uuid),this.emissiveMap&&this.emissiveMap.isTexture&&(n.emissiveMap=this.emissiveMap.toJSON(t).uuid),this.specularMap&&this.specularMap.isTexture&&(n.specularMap=this.specularMap.toJSON(t).uuid),this.specularIntensityMap&&this.specularIntensityMap.isTexture&&(n.specularIntensityMap=this.specularIntensityMap.toJSON(t).uuid),this.specularColorMap&&this.specularColorMap.isTexture&&(n.specularColorMap=this.specularColorMap.toJSON(t).uuid),this.envMap&&this.envMap.isTexture&&(n.envMap=this.envMap.toJSON(t).uuid,this.combine!==void 0&&(n.combine=this.combine)),this.envMapRotation!==void 0&&(n.envMapRotation=this.envMapRotation.toArray()),this.envMapIntensity!==void 0&&(n.envMapIntensity=this.envMapIntensity),this.reflectivity!==void 0&&(n.reflectivity=this.reflectivity),this.refractionRatio!==void 0&&(n.refractionRatio=this.refractionRatio),this.gradientMap&&this.gradientMap.isTexture&&(n.gradientMap=this.gradientMap.toJSON(t).uuid),this.transmission!==void 0&&(n.transmission=this.transmission),this.transmissionMap&&this.transmissionMap.isTexture&&(n.transmissionMap=this.transmissionMap.toJSON(t).uuid),this.thickness!==void 0&&(n.thickness=this.thickness),this.thicknessMap&&this.thicknessMap.isTexture&&(n.thicknessMap=this.thicknessMap.toJSON(t).uuid),this.attenuationDistance!==void 0&&(n.attenuationDistance=this.attenuationDistance),this.attenuationColor!==void 0&&(n.attenuationColor=this.attenuationColor.getHex()),this.size!==void 0&&(n.size=this.size),this.sizeAttenuation!==void 0&&(n.sizeAttenuation=this.sizeAttenuation),Array.isArray(this.clippingPlanes)&&this.clippingPlanes.length>0&&(n.clippingPlanes=this.clippingPlanes.map(r=>r.toJSON())),this.rotation!==void 0&&(n.rotation=this.rotation),this.depthPacking!==void 0&&(n.depthPacking=this.depthPacking),this.linewidth!==void 0&&(n.linewidth=this.linewidth),this.linecap!==void 0&&(n.linecap=this.linecap),this.linejoin!==void 0&&(n.linejoin=this.linejoin),this.dashSize!==void 0&&(n.dashSize=this.dashSize),this.gapSize!==void 0&&(n.gapSize=this.gapSize),this.scale!==void 0&&(n.scale=this.scale),this.wireframe!==void 0&&(n.wireframe=this.wireframe),this.wireframeLinewidth!==void 0&&(n.wireframeLinewidth=this.wireframeLinewidth),this.wireframeLinecap!==void 0&&(n.wireframeLinecap=this.wireframeLinecap),this.wireframeLinejoin!==void 0&&(n.wireframeLinejoin=this.wireframeLinejoin),this.flatShading!==void 0&&(n.flatShading=this.flatShading),this.fog!==void 0&&(n.fog=this.fog),Object.keys(this.userData).length>0&&(n.userData=this.userData);function s(r){let a=[];for(let o in r){let l=r[o];delete l.metadata,a.push(l)}return a}if(e){let r=s(t.textures),a=s(t.images);r.length>0&&(n.textures=r),a.length>0&&(n.images=a)}return n}fromJSON(t,e){if(t.uuid!==void 0&&(this.uuid=t.uuid),t.name!==void 0&&(this.name=t.name),t.color!==void 0&&this.color!==void 0&&this.color.setHex(t.color),t.roughness!==void 0&&(this.roughness=t.roughness),t.metalness!==void 0&&(this.metalness=t.metalness),t.sheen!==void 0&&(this.sheen=t.sheen),t.sheenColor!==void 0&&(this.sheenColor=new Ht().setHex(t.sheenColor)),t.sheenRoughness!==void 0&&(this.sheenRoughness=t.sheenRoughness),t.emissive!==void 0&&this.emissive!==void 0&&this.emissive.setHex(t.emissive),t.specular!==void 0&&this.specular!==void 0&&this.specular.setHex(t.specular),t.specularIntensity!==void 0&&(this.specularIntensity=t.specularIntensity),t.specularColor!==void 0&&this.specularColor!==void 0&&this.specularColor.setHex(t.specularColor),t.shininess!==void 0&&(this.shininess=t.shininess),t.clearcoat!==void 0&&(this.clearcoat=t.clearcoat),t.clearcoatRoughness!==void 0&&(this.clearcoatRoughness=t.clearcoatRoughness),t.diffuseRoughness!==void 0&&(this.diffuseRoughness=t.diffuseRoughness),t.dispersion!==void 0&&(this.dispersion=t.dispersion),t.retroreflectivity!==void 0&&(this.retroreflectivity=t.retroreflectivity),t.iridescence!==void 0&&(this.iridescence=t.iridescence),t.iridescenceIOR!==void 0&&(this.iridescenceIOR=t.iridescenceIOR),t.iridescenceThicknessMinimum!==void 0&&(this.iridescenceThicknessMinimum=t.iridescenceThicknessMinimum),t.iridescenceThicknessMaximum!==void 0&&(this.iridescenceThicknessMaximum=t.iridescenceThicknessMaximum),t.iridescenceThicknessRange!==void 0&&(this.iridescenceThicknessMinimum=t.iridescenceThicknessRange[0],this.iridescenceThicknessMaximum=t.iridescenceThicknessRange[1]),t.transmission!==void 0&&(this.transmission=t.transmission),t.thickness!==void 0&&(this.thickness=t.thickness),t.attenuationDistance!==void 0&&(this.attenuationDistance=t.attenuationDistance),t.attenuationColor!==void 0&&this.attenuationColor!==void 0&&this.attenuationColor.setHex(t.attenuationColor),t.anisotropy!==void 0&&(this.anisotropy=t.anisotropy),t.anisotropyRotation!==void 0&&(this.anisotropyRotation=t.anisotropyRotation),t.fog!==void 0&&(this.fog=t.fog),t.flatShading!==void 0&&(this.flatShading=t.flatShading),t.blending!==void 0&&(this.blending=t.blending),t.combine!==void 0&&(this.combine=t.combine),t.side!==void 0&&(this.side=t.side),t.shadowSide!==void 0&&(this.shadowSide=t.shadowSide),t.opacity!==void 0&&(this.opacity=t.opacity),t.transparent!==void 0&&(this.transparent=t.transparent),t.alphaTest!==void 0&&(this.alphaTest=t.alphaTest),t.alphaHash!==void 0&&(this.alphaHash=t.alphaHash),t.depthFunc!==void 0&&(this.depthFunc=t.depthFunc),t.depthTest!==void 0&&(this.depthTest=t.depthTest),t.depthWrite!==void 0&&(this.depthWrite=t.depthWrite),t.colorWrite!==void 0&&(this.colorWrite=t.colorWrite),t.clippingPlanes!==void 0&&(this.clippingPlanes=t.clippingPlanes.map(n=>new un().fromJSON(n))),t.clipIntersection!==void 0&&(this.clipIntersection=t.clipIntersection),t.clipShadows!==void 0&&(this.clipShadows=t.clipShadows),t.depthPacking!==void 0&&(this.depthPacking=t.depthPacking),t.blendSrc!==void 0&&(this.blendSrc=t.blendSrc),t.blendDst!==void 0&&(this.blendDst=t.blendDst),t.blendEquation!==void 0&&(this.blendEquation=t.blendEquation),t.blendSrcAlpha!==void 0&&(this.blendSrcAlpha=t.blendSrcAlpha),t.blendDstAlpha!==void 0&&(this.blendDstAlpha=t.blendDstAlpha),t.blendEquationAlpha!==void 0&&(this.blendEquationAlpha=t.blendEquationAlpha),t.blendColor!==void 0&&this.blendColor!==void 0&&this.blendColor.setHex(t.blendColor),t.blendAlpha!==void 0&&(this.blendAlpha=t.blendAlpha),t.stencilWriteMask!==void 0&&(this.stencilWriteMask=t.stencilWriteMask),t.stencilFunc!==void 0&&(this.stencilFunc=t.stencilFunc),t.stencilRef!==void 0&&(this.stencilRef=t.stencilRef),t.stencilFuncMask!==void 0&&(this.stencilFuncMask=t.stencilFuncMask),t.stencilFail!==void 0&&(this.stencilFail=t.stencilFail),t.stencilZFail!==void 0&&(this.stencilZFail=t.stencilZFail),t.stencilZPass!==void 0&&(this.stencilZPass=t.stencilZPass),t.stencilWrite!==void 0&&(this.stencilWrite=t.stencilWrite),t.wireframe!==void 0&&(this.wireframe=t.wireframe),t.wireframeLinewidth!==void 0&&(this.wireframeLinewidth=t.wireframeLinewidth),t.wireframeLinecap!==void 0&&(this.wireframeLinecap=t.wireframeLinecap),t.wireframeLinejoin!==void 0&&(this.wireframeLinejoin=t.wireframeLinejoin),t.rotation!==void 0&&(this.rotation=t.rotation),t.linewidth!==void 0&&(this.linewidth=t.linewidth),t.linecap!==void 0&&(this.linecap=t.linecap),t.linejoin!==void 0&&(this.linejoin=t.linejoin),t.dashSize!==void 0&&(this.dashSize=t.dashSize),t.gapSize!==void 0&&(this.gapSize=t.gapSize),t.scale!==void 0&&(this.scale=t.scale),t.polygonOffset!==void 0&&(this.polygonOffset=t.polygonOffset),t.polygonOffsetFactor!==void 0&&(this.polygonOffsetFactor=t.polygonOffsetFactor),t.polygonOffsetUnits!==void 0&&(this.polygonOffsetUnits=t.polygonOffsetUnits),t.dithering!==void 0&&(this.dithering=t.dithering),t.alphaToCoverage!==void 0&&(this.alphaToCoverage=t.alphaToCoverage),t.premultipliedAlpha!==void 0&&(this.premultipliedAlpha=t.premultipliedAlpha),t.forceSinglePass!==void 0&&(this.forceSinglePass=t.forceSinglePass),t.allowOverride!==void 0&&(this.allowOverride=t.allowOverride),t.visible!==void 0&&(this.visible=t.visible),t.toneMapped!==void 0&&(this.toneMapped=t.toneMapped),t.userData!==void 0&&(this.userData=t.userData),t.vertexColors!==void 0&&(typeof t.vertexColors=="number"?this.vertexColors=t.vertexColors>0:this.vertexColors=t.vertexColors),t.size!==void 0&&(this.size=t.size),t.sizeAttenuation!==void 0&&(this.sizeAttenuation=t.sizeAttenuation),t.map!==void 0&&(this.map=e[t.map]||null),t.matcap!==void 0&&(this.matcap=e[t.matcap]||null),t.alphaMap!==void 0&&(this.alphaMap=e[t.alphaMap]||null),t.bumpMap!==void 0&&(this.bumpMap=e[t.bumpMap]||null),t.bumpScale!==void 0&&(this.bumpScale=t.bumpScale),t.normalMap!==void 0&&(this.normalMap=e[t.normalMap]||null),t.normalMapType!==void 0&&(this.normalMapType=t.normalMapType),t.normalScale!==void 0){let n=t.normalScale;Array.isArray(n)===!1&&(n=[n,n]),this.normalScale=new Ft().fromArray(n)}return t.displacementMap!==void 0&&(this.displacementMap=e[t.displacementMap]||null),t.displacementScale!==void 0&&(this.displacementScale=t.displacementScale),t.displacementBias!==void 0&&(this.displacementBias=t.displacementBias),t.roughnessMap!==void 0&&(this.roughnessMap=e[t.roughnessMap]||null),t.metalnessMap!==void 0&&(this.metalnessMap=e[t.metalnessMap]||null),t.emissiveMap!==void 0&&(this.emissiveMap=e[t.emissiveMap]||null),t.emissiveIntensity!==void 0&&(this.emissiveIntensity=t.emissiveIntensity),t.specularMap!==void 0&&(this.specularMap=e[t.specularMap]||null),t.specularIntensityMap!==void 0&&(this.specularIntensityMap=e[t.specularIntensityMap]||null),t.specularColorMap!==void 0&&(this.specularColorMap=e[t.specularColorMap]||null),t.envMap!==void 0&&(this.envMap=e[t.envMap]||null),t.envMapRotation!==void 0&&this.envMapRotation.fromArray(t.envMapRotation),t.envMapIntensity!==void 0&&(this.envMapIntensity=t.envMapIntensity),t.reflectivity!==void 0&&(this.reflectivity=t.reflectivity),t.refractionRatio!==void 0&&(this.refractionRatio=t.refractionRatio),t.lightMap!==void 0&&(this.lightMap=e[t.lightMap]||null),t.lightMapIntensity!==void 0&&(this.lightMapIntensity=t.lightMapIntensity),t.aoMap!==void 0&&(this.aoMap=e[t.aoMap]||null),t.aoMapIntensity!==void 0&&(this.aoMapIntensity=t.aoMapIntensity),t.gradientMap!==void 0&&(this.gradientMap=e[t.gradientMap]||null),t.clearcoatMap!==void 0&&(this.clearcoatMap=e[t.clearcoatMap]||null),t.clearcoatRoughnessMap!==void 0&&(this.clearcoatRoughnessMap=e[t.clearcoatRoughnessMap]||null),t.clearcoatNormalMap!==void 0&&(this.clearcoatNormalMap=e[t.clearcoatNormalMap]||null),t.clearcoatNormalScale!==void 0&&(this.clearcoatNormalScale=new Ft().fromArray(t.clearcoatNormalScale)),t.diffuseRoughnessMap!==void 0&&(this.diffuseRoughnessMap=e[t.diffuseRoughnessMap]||null),t.iridescenceMap!==void 0&&(this.iridescenceMap=e[t.iridescenceMap]||null),t.iridescenceThicknessMap!==void 0&&(this.iridescenceThicknessMap=e[t.iridescenceThicknessMap]||null),t.transmissionMap!==void 0&&(this.transmissionMap=e[t.transmissionMap]||null),t.thicknessMap!==void 0&&(this.thicknessMap=e[t.thicknessMap]||null),t.anisotropyMap!==void 0&&(this.anisotropyMap=e[t.anisotropyMap]||null),t.sheenColorMap!==void 0&&(this.sheenColorMap=e[t.sheenColorMap]||null),t.sheenRoughnessMap!==void 0&&(this.sheenRoughnessMap=e[t.sheenRoughnessMap]||null),this}clone(){return new this.constructor().copy(this)}copy(t){this.name=t.name,this.blending=t.blending,this.side=t.side,this.vertexColors=t.vertexColors,this.opacity=t.opacity,this.transparent=t.transparent,this.blendSrc=t.blendSrc,this.blendDst=t.blendDst,this.blendEquation=t.blendEquation,this.blendSrcAlpha=t.blendSrcAlpha,this.blendDstAlpha=t.blendDstAlpha,this.blendEquationAlpha=t.blendEquationAlpha,this.blendColor.copy(t.blendColor),this.blendAlpha=t.blendAlpha,this.depthFunc=t.depthFunc,this.depthTest=t.depthTest,this.depthWrite=t.depthWrite,this.stencilWriteMask=t.stencilWriteMask,this.stencilFunc=t.stencilFunc,this.stencilRef=t.stencilRef,this.stencilFuncMask=t.stencilFuncMask,this.stencilFail=t.stencilFail,this.stencilZFail=t.stencilZFail,this.stencilZPass=t.stencilZPass,this.stencilWrite=t.stencilWrite;let e=t.clippingPlanes,n=null;if(e!==null){let s=e.length;n=new Array(s);for(let r=0;r!==s;++r)n[r]=e[r].clone()}return this.clippingPlanes=n,this.clipIntersection=t.clipIntersection,this.clipShadows=t.clipShadows,this.shadowSide=t.shadowSide,this.colorWrite=t.colorWrite,this.precision=t.precision,this.polygonOffset=t.polygonOffset,this.polygonOffsetFactor=t.polygonOffsetFactor,this.polygonOffsetUnits=t.polygonOffsetUnits,this.dithering=t.dithering,this.alphaTest=t.alphaTest,this.alphaHash=t.alphaHash,this.alphaToCoverage=t.alphaToCoverage,this.premultipliedAlpha=t.premultipliedAlpha,this.forceSinglePass=t.forceSinglePass,this.allowOverride=t.allowOverride,this.visible=t.visible,this.toneMapped=t.toneMapped,this.userData=JSON.parse(JSON.stringify(t.userData)),this}dispose(){this.dispatchEvent({type:"dispose"})}set needsUpdate(t){t===!0&&this.version++}};var Qn=new O,Ul=new O,ia=new O,sa=new O,ni=class{constructor(t=new O,e=new O(0,0,-1)){this.origin=t,this.direction=e}set(t,e){return this.origin.copy(t),this.direction.copy(e),this}copy(t){return this.origin.copy(t.origin),this.direction.copy(t.direction),this}at(t,e){return e.copy(this.origin).addScaledVector(this.direction,t)}lookAt(t){return this.direction.copy(t).sub(this.origin).normalize(),this}recast(t){return this.origin.copy(this.at(t,Qn)),this}closestPointToPoint(t,e){e.subVectors(t,this.origin);let n=e.dot(this.direction);return n<0?e.copy(this.origin):e.copy(this.origin).addScaledVector(this.direction,n)}distanceToPoint(t){return Math.sqrt(this.distanceSqToPoint(t))}distanceSqToPoint(t){let e=Qn.subVectors(t,this.origin).dot(this.direction);return e<0?this.origin.distanceToSquared(t):(Qn.copy(this.origin).addScaledVector(this.direction,e),Qn.distanceToSquared(t))}distanceSqToSegment(t,e,n,s){Ul.copy(t).add(e).multiplyScalar(.5),ia.copy(e).sub(t).normalize(),sa.copy(this.origin).sub(Ul);let r=t.distanceTo(e)*.5,a=-this.direction.dot(ia),o=sa.dot(this.direction),l=-sa.dot(ia),c=sa.lengthSq(),h=Math.abs(1-a*a),d,u,m,p;if(h>0)if(d=a*l-o,u=a*o-l,p=r*h,d>=0)if(u>=-p)if(u<=p){let x=1/h;d*=x,u*=x,m=d*(d+a*u+2*o)+u*(a*d+u+2*l)+c}else u=r,d=Math.max(0,-(a*u+o)),m=-d*d+u*(u+2*l)+c;else u=-r,d=Math.max(0,-(a*u+o)),m=-d*d+u*(u+2*l)+c;else u<=-p?(d=Math.max(0,-(-a*r+o)),u=d>0?-r:Math.min(Math.max(-r,-l),r),m=-d*d+u*(u+2*l)+c):u<=p?(d=0,u=Math.min(Math.max(-r,-l),r),m=u*(u+2*l)+c):(d=Math.max(0,-(a*r+o)),u=d>0?r:Math.min(Math.max(-r,-l),r),m=-d*d+u*(u+2*l)+c);else u=a>0?-r:r,d=Math.max(0,-(a*u+o)),m=-d*d+u*(u+2*l)+c;return n&&n.copy(this.origin).addScaledVector(this.direction,d),s&&s.copy(Ul).addScaledVector(ia,u),m}intersectSphere(t,e){if(t.radius<0)return null;Qn.subVectors(t.center,this.origin);let n=Qn.dot(this.direction),s=Qn.dot(Qn)-n*n,r=t.radius*t.radius;if(s>r)return null;let a=Math.sqrt(r-s),o=n-a,l=n+a;return l<0?null:o<0?this.at(l,e):this.at(o,e)}intersectsSphere(t){return t.radius<0?!1:this.distanceSqToPoint(t.center)<=t.radius*t.radius}distanceToPlane(t){let e=t.normal.dot(this.direction);if(e===0)return t.distanceToPoint(this.origin)===0?0:null;let n=-(this.origin.dot(t.normal)+t.constant)/e;return n>=0?n:null}intersectPlane(t,e){let n=this.distanceToPlane(t);return n===null?null:this.at(n,e)}intersectsPlane(t){let e=t.distanceToPoint(this.origin);return e===0||t.normal.dot(this.direction)*e<0}intersectBox(t,e){let n,s,r,a,o,l,c=1/this.direction.x,h=1/this.direction.y,d=1/this.direction.z,u=this.origin;return c>=0?(n=(t.min.x-u.x)*c,s=(t.max.x-u.x)*c):(n=(t.max.x-u.x)*c,s=(t.min.x-u.x)*c),h>=0?(r=(t.min.y-u.y)*h,a=(t.max.y-u.y)*h):(r=(t.max.y-u.y)*h,a=(t.min.y-u.y)*h),n>a||r>s||((r>n||isNaN(n))&&(n=r),(a<s||isNaN(s))&&(s=a),d>=0?(o=(t.min.z-u.z)*d,l=(t.max.z-u.z)*d):(o=(t.max.z-u.z)*d,l=(t.min.z-u.z)*d),n>l||o>s)||((o>n||n!==n)&&(n=o),(l<s||s!==s)&&(s=l),s<0)?null:this.at(n>=0?n:s,e)}intersectsBox(t){return this.intersectBox(t,Qn)!==null}intersectTriangle(t,e,n,s,r){let a=this.origin,o=this.direction,l=o.x,c=o.y,h=o.z,d=t.x-a.x,u=t.y-a.y,m=t.z-a.z,p=e.x-a.x,x=e.y-a.y,f=e.z-a.z,_=n.x-a.x,y=n.y-a.y,w=n.z-a.z,M=Math.abs(l),A=Math.abs(c),C=Math.abs(h),v,b,D,E,P,I,F,L,V,G,H,st;if(M>=A&&M>=C?(D=l,I=d,V=p,st=_,l>=0?(v=c,b=h,E=u,P=m,F=x,L=f,G=y,H=w):(v=h,b=c,E=m,P=u,F=f,L=x,G=w,H=y)):A>=C?(D=c,I=u,V=x,st=y,c>=0?(v=h,b=l,E=m,P=d,F=f,L=p,G=w,H=_):(v=l,b=h,E=d,P=m,F=p,L=f,G=_,H=w)):(D=h,I=m,V=f,st=w,h>=0?(v=l,b=c,E=d,P=u,F=p,L=x,G=_,H=y):(v=c,b=l,E=u,P=d,F=x,L=p,G=y,H=_)),D===0)return null;let q=v/D,Q=b/D,it=1/D,St=E-q*I,Ot=P-Q*I,tt=F-q*V,dt=L-Q*V,Mt=G-q*st,Pt=H-Q*st,gt=Mt*dt-Pt*tt,Bt=St*Pt-Ot*Mt,oe=tt*Ot-dt*St;if(s){if(gt<0||Bt<0||oe<0)return null}else if((gt<0||Bt<0||oe<0)&&(gt>0||Bt>0||oe>0))return null;let It=gt+Bt+oe;if(It===0)return null;let jt=it*(gt*I+Bt*V+oe*st);return(It>0?jt<0:jt>0)?null:this.at(jt/It,r)}applyMatrix4(t){return this.origin.applyMatrix4(t),this.direction.transformDirection(t),this}equals(t){return t.origin.equals(this.origin)&&t.direction.equals(this.direction)}clone(){return new this.constructor().copy(this)}},ws=class extends In{constructor(t){super(),this.isMeshBasicMaterial=!0,this.type="MeshBasicMaterial",this.color=new Ht(16777215),this.map=null,this.lightMap=null,this.lightMapIntensity=1,this.aoMap=null,this.aoMapIntensity=1,this.specularMap=null,this.alphaMap=null,this.envMap=null,this.envMapRotation=new kn,this.combine=no,this.reflectivity=1,this.refractionRatio=.98,this.wireframe=!1,this.wireframeLinewidth=1,this.wireframeLinecap="round",this.wireframeLinejoin="round",this.fog=!0,this.setValues(t)}copy(t){return super.copy(t),this.color.copy(t.color),this.map=t.map,this.lightMap=t.lightMap,this.lightMapIntensity=t.lightMapIntensity,this.aoMap=t.aoMap,this.aoMapIntensity=t.aoMapIntensity,this.specularMap=t.specularMap,this.alphaMap=t.alphaMap,this.envMap=t.envMap,this.envMapRotation.copy(t.envMapRotation),this.combine=t.combine,this.reflectivity=t.reflectivity,this.refractionRatio=t.refractionRatio,this.wireframe=t.wireframe,this.wireframeLinewidth=t.wireframeLinewidth,this.wireframeLinecap=t.wireframeLinecap,this.wireframeLinejoin=t.wireframeLinejoin,this.fog=t.fog,this}},Oh=new Jt,Bi=new ni,ra=new an,Bh=new O,aa=new O,oa=new O,la=new O,Fl=new O,ca=new O,kh=new O,ha=new O,xe=class extends Ie{constructor(t=new ke,e=new ws){super(),this.isMesh=!0,this.type="Mesh",this.geometry=t,this.material=e,this.morphTargetDictionary=void 0,this.morphTargetInfluences=void 0,this.count=1,this.updateMorphTargets()}copy(t,e){return super.copy(t,e),t.morphTargetInfluences!==void 0?this.morphTargetInfluences=t.morphTargetInfluences.slice():this.morphTargetInfluences=void 0,t.morphTargetDictionary!==void 0?this.morphTargetDictionary=Object.assign({},t.morphTargetDictionary):this.morphTargetDictionary=void 0,this.material=Array.isArray(t.material)?t.material.slice():t.material,this.geometry=t.geometry,this}updateMorphTargets(){let e=this.geometry.morphAttributes,n=Object.keys(e);if(n.length>0){let s=e[n[0]];if(s!==void 0){this.morphTargetInfluences=[],this.morphTargetDictionary={};for(let r=0,a=s.length;r<a;r++){let o=s[r].name||String(r);this.morphTargetInfluences.push(0),this.morphTargetDictionary[o]=r}}}}getVertexPosition(t,e){let n=this.geometry,s=n.attributes.position,r=n.morphAttributes.position,a=n.morphTargetsRelative;e.fromBufferAttribute(s,t);let o=this.morphTargetInfluences;if(r&&o){ca.set(0,0,0);for(let l=0,c=r.length;l<c;l++){let h=o[l],d=r[l];h!==0&&(Fl.fromBufferAttribute(d,t),a?ca.addScaledVector(Fl,h):ca.addScaledVector(Fl.sub(e),h))}e.add(ca)}return e}intersectsFrustum(t){return t.intersectsObject(this)}raycast(t,e){let n=this.geometry,s=this.material,r=this.matrixWorld;s!==void 0&&(n.boundingSphere===null&&n.computeBoundingSphere(),ra.copy(n.boundingSphere),ra.applyMatrix4(r),Bi.copy(t.ray).recast(t.near),!(ra.containsPoint(Bi.origin)===!1&&(Bi.intersectSphere(ra,Bh)===null||Bi.origin.distanceToSquared(Bh)>(t.far-t.near)**2))&&(Oh.copy(r).invert(),Bi.copy(t.ray).applyMatrix4(Oh),!(n.boundingBox!==null&&Bi.intersectsBox(n.boundingBox)===!1)&&this._computeIntersections(t,e,Bi)))}_computeIntersections(t,e,n){let s,r=this.geometry,a=this.material,o=r.index,l=r.attributes.position,c=r.attributes.uv,h=r.attributes.uv1,d=r.attributes.normal,u=r.groups,m=r.drawRange;if(o!==null)if(Array.isArray(a))for(let p=0,x=u.length;p<x;p++){let f=u[p],_=a[f.materialIndex],y=Math.max(f.start,m.start),w=Math.min(o.count,Math.min(f.start+f.count,m.start+m.count));for(let M=y,A=w;M<A;M+=3){let C=o.getX(M),v=o.getX(M+1),b=o.getX(M+2);s=ua(this,_,t,n,c,h,d,C,v,b),s&&(s.faceIndex=Math.floor(M/3),s.face.materialIndex=f.materialIndex,e.push(s))}}else{let p=Math.max(0,m.start),x=Math.min(o.count,m.start+m.count);for(let f=p,_=x;f<_;f+=3){let y=o.getX(f),w=o.getX(f+1),M=o.getX(f+2);s=ua(this,a,t,n,c,h,d,y,w,M),s&&(s.faceIndex=Math.floor(f/3),e.push(s))}}else if(l!==void 0)if(Array.isArray(a))for(let p=0,x=u.length;p<x;p++){let f=u[p],_=a[f.materialIndex],y=Math.max(f.start,m.start),w=Math.min(l.count,Math.min(f.start+f.count,m.start+m.count));for(let M=y,A=w;M<A;M+=3){let C=M,v=M+1,b=M+2;s=ua(this,_,t,n,c,h,d,C,v,b),s&&(s.faceIndex=Math.floor(M/3),s.face.materialIndex=f.materialIndex,e.push(s))}}else{let p=Math.max(0,m.start),x=Math.min(l.count,m.start+m.count);for(let f=p,_=x;f<_;f+=3){let y=f,w=f+1,M=f+2;s=ua(this,a,t,n,c,h,d,y,w,M),s&&(s.faceIndex=Math.floor(f/3),e.push(s))}}}};function Mp(i,t,e,n,s,r,a,o){let l;if(t.side===Ve?l=n.intersectTriangle(a,r,s,!0,o):l=n.intersectTriangle(s,r,a,t.side===Ei,o),l===null)return null;ha.copy(o),ha.applyMatrix4(i.matrixWorld);let c=e.ray.origin.distanceTo(ha);return c<e.near||c>e.far?null:{distance:c,point:ha.clone(),object:i}}function ua(i,t,e,n,s,r,a,o,l,c){i.getVertexPosition(o,aa),i.getVertexPosition(l,oa),i.getVertexPosition(c,la);let h=Mp(i,t,e,n,aa,oa,la,kh);if(h){let d=new O;_i.getBarycoord(kh,aa,oa,la,d),s&&(h.uv=_i.getInterpolatedAttribute(s,o,l,c,d,new Ft)),r&&(h.uv1=_i.getInterpolatedAttribute(r,o,l,c,d,new Ft)),a&&(h.normal=_i.getInterpolatedAttribute(a,o,l,c,d,new O),h.normal.dot(n.direction)>0&&h.normal.multiplyScalar(-1));let u={a:o,b:l,c,normal:new O,materialIndex:0};_i.getNormal(aa,oa,la,u.normal),h.face=u,h.barycoord=d}return h}var ar=class extends rn{constructor(t=null,e=1,n=1,s,r,a,o,l,c=Be,h=Be,d,u){super(null,a,o,l,c,h,s,r,d,u),this.isDataTexture=!0,this.image={data:t,width:e,height:n},this.generateMipmaps=!1,this.flipY=!1,this.unpackAlignment=1}};var or=class extends Ae{constructor(t,e,n,s=1){super(t,e,n),this.isInstancedBufferAttribute=!0,this.meshPerAttribute=s}copy(t){return super.copy(t),this.meshPerAttribute=t.meshPerAttribute,this}toJSON(){let t=super.toJSON();return t.meshPerAttribute=this.meshPerAttribute,t.isInstancedBufferAttribute=!0,t}},hs=new Jt,zh=new Jt,da=[],Vh=new _e,wp=new Jt,qs=new xe,Ys=new an,lr=class extends xe{constructor(t,e,n){super(t,e),this.isInstancedMesh=!0,this.instanceMatrix=new or(new Float32Array(n*16),16),this.instanceColor=null,this.morphTexture=null,this.count=n,this.boundingBox=null,this.boundingSphere=null;for(let s=0;s<n;s++)this.setMatrixAt(s,wp)}computeBoundingBox(){let t=this.geometry,e=this.count;this.boundingBox===null&&(this.boundingBox=new _e),t.boundingBox===null&&t.computeBoundingBox(),this.boundingBox.makeEmpty();for(let n=0;n<e;n++)this.getMatrixAt(n,hs),Vh.copy(t.boundingBox).applyMatrix4(hs),this.boundingBox.union(Vh)}computeBoundingSphere(){let t=this.geometry,e=this.count;this.boundingSphere===null&&(this.boundingSphere=new an),t.boundingSphere===null&&t.computeBoundingSphere(),this.boundingSphere.makeEmpty();for(let n=0;n<e;n++)this.getMatrixAt(n,hs),Ys.copy(t.boundingSphere).applyMatrix4(hs),this.boundingSphere.union(Ys)}copy(t,e){return super.copy(t,e),this.instanceMatrix.copy(t.instanceMatrix),this.morphTexture=t.morphTexture!==null?t.morphTexture.clone():null,this.instanceColor=t.instanceColor!==null?t.instanceColor.clone():null,this.count=t.count,this.boundingBox=t.boundingBox!==null?t.boundingBox.clone():null,this.boundingSphere=t.boundingSphere!==null?t.boundingSphere.clone():null,this}getColorAt(t,e){return this.instanceColor===null?e.setRGB(1,1,1):e.fromArray(this.instanceColor.array,t*3)}getMatrixAt(t,e){return e.fromArray(this.instanceMatrix.array,t*16)}getMorphAt(t,e){let n=e.morphTargetInfluences,s=this.morphTexture.source.data.data,r=n.length+1,a=t*r+1;for(let o=0;o<n.length;o++)n[o]=s[a+o]}raycast(t,e){let n=this.matrixWorld,s=this.count;if(qs.geometry=this.geometry,qs.material=this.material,qs.material!==void 0&&(this.boundingSphere===null&&this.computeBoundingSphere(),Ys.copy(this.boundingSphere),Ys.applyMatrix4(n),t.ray.intersectsSphere(Ys)!==!1))for(let r=0;r<s;r++){this.getMatrixAt(r,hs),zh.multiplyMatrices(n,hs),qs.matrixWorld=zh,qs.raycast(t,da);for(let a=0,o=da.length;a<o;a++){let l=da[a];l.instanceId=r,l.object=this,e.push(l)}da.length=0}}setColorAt(t,e){return this.instanceColor===null&&(this.instanceColor=new or(new Float32Array(this.instanceMatrix.count*3).fill(1),3)),e.toArray(this.instanceColor.array,t*3),this}setMatrixAt(t,e){return e.toArray(this.instanceMatrix.array,t*16),this}setMorphAt(t,e){let n=e.morphTargetInfluences,s=n.length+1;this.morphTexture===null&&(this.morphTexture=new ar(new Float32Array(s*this.count),s,this.count,co,yn));let r=this.morphTexture.source.data.data,a=0;for(let c=0;c<n.length;c++)a+=n[c];let o=this.geometry.morphTargetsRelative?1:1-a,l=s*t;return r[l]=o,r.set(n,l+1),this}updateMorphTargets(){}dispose(){super.dispose(),this.instanceMatrix.dispose(),this.instanceColor!==null&&this.instanceColor.dispose(),this.morphTexture!==null&&(this.morphTexture.dispose(),this.morphTexture=null)}},ki=new an,Ep=new Ft(.5,.5),fa=new O,zn=class{constructor(t=new un,e=new un,n=new un,s=new un,r=new un,a=new un){this.planes=[t,e,n,s,r,a]}set(t,e,n,s,r,a){let o=this.planes;return o[0].copy(t),o[1].copy(e),o[2].copy(n),o[3].copy(s),o[4].copy(r),o[5].copy(a),this}copy(t){let e=this.planes;for(let n=0;n<6;n++)e[n].copy(t.planes[n]);return this}setFromProjectionMatrix(t,e=_n,n=!1){let s=this.planes,r=t.elements,a=r[0],o=r[1],l=r[2],c=r[3],h=r[4],d=r[5],u=r[6],m=r[7],p=r[8],x=r[9],f=r[10],_=r[11],y=r[12],w=r[13],M=r[14],A=r[15];if(s[0].setComponents(c-a,m-h,_-p,A-y).normalize(),s[1].setComponents(c+a,m+h,_+p,A+y).normalize(),s[2].setComponents(c+o,m+d,_+x,A+w).normalize(),s[3].setComponents(c-o,m-d,_-x,A-w).normalize(),n)s[4].setComponents(l,u,f,M).normalize(),s[5].setComponents(c-l,m-u,_-f,A-M).normalize();else if(s[4].setComponents(c-l,m-u,_-f,A-M).normalize(),e===_n)s[5].setComponents(c+l,m+u,_+f,A+M).normalize();else if(e===xs)s[5].setComponents(l,u,f,M).normalize();else throw new Error("THREE.Frustum.setFromProjectionMatrix(): Invalid coordinate system: "+e);return this}intersectsObject(t){if(t.boundingSphere!==void 0)t.boundingSphere===null&&t.computeBoundingSphere(),ki.copy(t.boundingSphere).applyMatrix4(t.matrixWorld);else{let e=t.geometry;e.boundingSphere===null&&e.computeBoundingSphere(),ki.copy(e.boundingSphere).applyMatrix4(t.matrixWorld)}return this.intersectsSphere(ki)}intersectsSprite(t){ki.center.set(0,0,0);let e=Ep.distanceTo(t.center);return ki.radius=.7071067811865476+e,ki.applyMatrix4(t.matrixWorld),this.intersectsSphere(ki)}intersectsSphere(t){let e=this.planes,n=t.center,s=-t.radius;for(let r=0;r<6;r++)if(e[r].distanceToPoint(n)<s)return!1;return!0}intersectsBox(t){let e=this.planes;for(let n=0;n<6;n++){let s=e[n];if(fa.x=s.normal.x>0?t.max.x:t.min.x,fa.y=s.normal.y>0?t.max.y:t.min.y,fa.z=s.normal.z>0?t.max.z:t.min.z,s.distanceToPoint(fa)<0)return!1}return!0}containsPoint(t){let e=this.planes;for(let n=0;n<6;n++)if(e[n].distanceToPoint(t)<0)return!1;return!0}clone(){return new this.constructor().copy(this)}},Hh=new Jt,Ba=class i{constructor(){this.coordinateSystem=_n,this._frustums=[],this._count=0}setFromArrayCamera(t){let e=t.cameras,n=this._frustums;for(let s=0;s<e.length;s++){let r=e[s];Hh.multiplyMatrices(r.projectionMatrix,r.matrixWorldInverse),n[s]===void 0&&(n[s]=new zn),n[s].setFromProjectionMatrix(Hh,r.coordinateSystem,r.reversedDepth)}return this._count=e.length,this}getFrustum(t){return this._frustums[t]}intersectsObject(t){let e=this._frustums;for(let n=0;n<this._count;n++)if(e[n].intersectsObject(t))return!0;return!1}intersectsSprite(t){let e=this._frustums;for(let n=0;n<this._count;n++)if(e[n].intersectsSprite(t))return!0;return!1}intersectsSphere(t){let e=this._frustums;for(let n=0;n<this._count;n++)if(e[n].intersectsSphere(t))return!0;return!1}intersectsBox(t){let e=this._frustums;for(let n=0;n<this._count;n++)if(e[n].intersectsBox(t))return!0;return!1}containsPoint(t){let e=this._frustums;for(let n=0;n<this._count;n++)if(e[n].containsPoint(t))return!0;return!1}copy(t){this.coordinateSystem=t.coordinateSystem;let e=this._frustums,n=t._frustums;for(let s=0;s<t._count;s++)e[s]===void 0&&(e[s]=new zn),e[s].copy(n[s]);return this._count=t._count,this}clone(){return new i().copy(this)}};var Hi=class extends In{constructor(t){super(),this.isLineBasicMaterial=!0,this.type="LineBasicMaterial",this.color=new Ht(16777215),this.map=null,this.linewidth=1,this.linecap="round",this.linejoin="round",this.fog=!0,this.setValues(t)}copy(t){return super.copy(t),this.color.copy(t.color),this.map=t.map,this.linewidth=t.linewidth,this.linecap=t.linecap,this.linejoin=t.linejoin,this.fog=t.fog,this}},ka=new O,za=new O,Gh=new Jt,Zs=new ni,pa=new an,Ol=new O,Wh=new O,Va=class extends Ie{constructor(t=new ke,e=new Hi){super(),this.isLine=!0,this.type="Line",this.geometry=t,this.material=e,this.morphTargetDictionary=void 0,this.morphTargetInfluences=void 0,this.updateMorphTargets()}copy(t,e){return super.copy(t,e),t.morphTargetInfluences!==void 0?this.morphTargetInfluences=t.morphTargetInfluences.slice():this.morphTargetInfluences=void 0,t.morphTargetDictionary!==void 0?this.morphTargetDictionary=Object.assign({},t.morphTargetDictionary):this.morphTargetDictionary=void 0,this.material=Array.isArray(t.material)?t.material.slice():t.material,this.geometry=t.geometry,this}computeLineDistances(){let t=this.geometry;if(t.index===null){let e=t.attributes.position,n=[0];for(let s=1,r=e.count;s<r;s++)ka.fromBufferAttribute(e,s-1),za.fromBufferAttribute(e,s),n[s]=n[s-1],n[s]+=ka.distanceTo(za);t.setAttribute("lineDistance",new Pe(n,1))}else Ut("Line.computeLineDistances(): Computation only possible with non-indexed BufferGeometry.");return this}intersectsFrustum(t){return t.intersectsObject(this)}raycast(t,e){let n=this.geometry,s=this.matrixWorld,r=t.params.Line.threshold,a=n.drawRange;if(n.boundingSphere===null&&n.computeBoundingSphere(),pa.copy(n.boundingSphere),pa.applyMatrix4(s),pa.radius+=r,t.ray.intersectsSphere(pa)===!1)return;Gh.copy(s).invert(),Zs.copy(t.ray).applyMatrix4(Gh);let o=r/((this.scale.x+this.scale.y+this.scale.z)/3),l=o*o,c=this.isLineSegments?2:1,h=n.index,u=n.attributes.position;if(h!==null){let m=Math.max(0,a.start),p=Math.min(h.count,a.start+a.count);for(let x=m,f=p-1;x<f;x+=c){let _=h.getX(x),y=h.getX(x+1),w=ma(this,t,Zs,l,_,y,x);w&&e.push(w)}if(this.isLineLoop){let x=h.getX(p-1),f=h.getX(m),_=ma(this,t,Zs,l,x,f,p-1);_&&e.push(_)}}else{let m=Math.max(0,a.start),p=Math.min(u.count,a.start+a.count);for(let x=m,f=p-1;x<f;x+=c){let _=ma(this,t,Zs,l,x,x+1,x);_&&e.push(_)}if(this.isLineLoop){let x=ma(this,t,Zs,l,p-1,m,p-1);x&&e.push(x)}}}updateMorphTargets(){let e=this.geometry.morphAttributes,n=Object.keys(e);if(n.length>0){let s=e[n[0]];if(s!==void 0){this.morphTargetInfluences=[],this.morphTargetDictionary={};for(let r=0,a=s.length;r<a;r++){let o=s[r].name||String(r);this.morphTargetInfluences.push(0),this.morphTargetDictionary[o]=r}}}}};function ma(i,t,e,n,s,r,a){let o=i.geometry.attributes.position;if(ka.fromBufferAttribute(o,s),za.fromBufferAttribute(o,r),e.distanceSqToSegment(ka,za,Ol,Wh)>n)return;Ol.applyMatrix4(i.matrixWorld);let c=t.ray.origin.distanceTo(Ol);if(!(c<t.near||c>t.far))return{distance:c,point:Wh.clone().applyMatrix4(i.matrixWorld),index:a,face:null,faceIndex:null,barycoord:null,object:i}}var $h=new O,Xh=new O,Es=class extends Va{constructor(t,e){super(t,e),this.isLineSegments=!0,this.type="LineSegments"}computeLineDistances(){let t=this.geometry;if(t.index===null){let e=t.attributes.position,n=[];for(let s=0,r=e.count;s<r;s+=2)$h.fromBufferAttribute(e,s),Xh.fromBufferAttribute(e,s+1),n[s]=s===0?0:n[s-1],n[s+1]=n[s]+$h.distanceTo(Xh);t.setAttribute("lineDistance",new Pe(n,1))}else Ut("LineSegments.computeLineDistances(): Computation only possible with non-indexed BufferGeometry.");return this}};var As=class extends In{constructor(t){super(),this.isPointsMaterial=!0,this.type="PointsMaterial",this.color=new Ht(16777215),this.map=null,this.alphaMap=null,this.size=1,this.sizeAttenuation=!0,this.fog=!0,this.setValues(t)}copy(t){return super.copy(t),this.color.copy(t.color),this.map=t.map,this.alphaMap=t.alphaMap,this.size=t.size,this.sizeAttenuation=t.sizeAttenuation,this.fog=t.fog,this}},qh=new Jt,Wl=new ni,ga=new an,_a=new O,cr=class extends Ie{constructor(t=new ke,e=new As){super(),this.isPoints=!0,this.type="Points",this.geometry=t,this.material=e,this.morphTargetDictionary=void 0,this.morphTargetInfluences=void 0,this.updateMorphTargets()}copy(t,e){return super.copy(t,e),t.morphTargetInfluences!==void 0?this.morphTargetInfluences=t.morphTargetInfluences.slice():this.morphTargetInfluences=void 0,t.morphTargetDictionary!==void 0?this.morphTargetDictionary=Object.assign({},t.morphTargetDictionary):this.morphTargetDictionary=void 0,this.material=Array.isArray(t.material)?t.material.slice():t.material,this.geometry=t.geometry,this}intersectsFrustum(t){return t.intersectsObject(this)}raycast(t,e){let n=this.geometry,s=this.matrixWorld,r=t.params.Points.threshold,a=n.drawRange;if(n.boundingSphere===null&&n.computeBoundingSphere(),ga.copy(n.boundingSphere),ga.applyMatrix4(s),ga.radius+=r,t.ray.intersectsSphere(ga)===!1)return;qh.copy(s).invert(),Wl.copy(t.ray).applyMatrix4(qh);let o=r/((this.scale.x+this.scale.y+this.scale.z)/3),l=o*o,c=n.index,d=n.attributes.position;if(c!==null){let u=Math.max(0,a.start),m=Math.min(c.count,a.start+a.count);for(let p=u,x=m;p<x;p++){let f=c.getX(p);_a.fromBufferAttribute(d,f),Yh(_a,f,l,s,t,e,this)}}else{let u=Math.max(0,a.start),m=Math.min(d.count,a.start+a.count);for(let p=u,x=m;p<x;p++)_a.fromBufferAttribute(d,p),Yh(_a,p,l,s,t,e,this)}}updateMorphTargets(){let e=this.geometry.morphAttributes,n=Object.keys(e);if(n.length>0){let s=e[n[0]];if(s!==void 0){this.morphTargetInfluences=[],this.morphTargetDictionary={};for(let r=0,a=s.length;r<a;r++){let o=s[r].name||String(r);this.morphTargetInfluences.push(0),this.morphTargetDictionary[o]=r}}}}};function Yh(i,t,e,n,s,r,a){let o=Wl.distanceSqToPoint(i);if(o<e){let l=new O;Wl.closestPointToPoint(i,l),l.applyMatrix4(n);let c=s.ray.origin.distanceTo(l);if(c<s.near||c>s.far)return;r.push({distance:c,distanceToRay:Math.sqrt(o),point:l,index:t,face:null,faceIndex:null,barycoord:null,object:a})}}var hr=class extends rn{constructor(t=[],e=$i,n,s,r,a,o,l,c,h){super(t,e,n,s,r,a,o,l,c,h),this.isCubeTexture=!0,this.flipY=!1}get images(){return this.image}set images(t){this.image=t}};var ii=class extends rn{constructor(t,e,n=Ln,s,r,a,o=Be,l=Be,c,h=ei,d=1){if(h!==ei&&h!==ri)throw new Error("THREE.DepthTexture: format must be either THREE.DepthFormat or THREE.DepthStencilFormat");let u={width:t,height:e,depth:d};super(u,s,r,a,o,l,h,n,c),this.isDepthTexture=!0,this.flipY=!1,this.generateMipmaps=!1,this.compareFunction=null}copy(t){return super.copy(t),this.source=new bs(Object.assign({},t.image)),this.compareFunction=t.compareFunction,this}toJSON(t){let e=super.toJSON(t);return e.compareFunction=this.compareFunction,e}},ur=class extends ii{constructor(t,e=Ln,n=$i,s,r,a=Be,o=Be,l,c=ei){let h={width:t,height:t,depth:1},d=[h,h,h,h,h,h];super(t,t,e,n,s,r,a,o,l,c),this.image=d,this.isCubeDepthTexture=!0,this.isCubeTexture=!0}get images(){return this.image}set images(t){this.image=t}},dr=class extends rn{constructor(t=null){super(),this.sourceTexture=t,this.isExternalTexture=!0}copy(t){return super.copy(t),this.sourceTexture=t.sourceTexture,this}},xi=class i extends ke{constructor(t=1,e=1,n=1,s=1,r=1,a=1){super(),this.type="BoxGeometry",this.parameters={width:t,height:e,depth:n,widthSegments:s,heightSegments:r,depthSegments:a};let o=this;s=Math.floor(s),r=Math.floor(r),a=Math.floor(a);let l=[],c=[],h=[],d=[],u=0,m=0;p("z","y","x",-1,-1,n,e,t,a,r,0),p("z","y","x",1,-1,n,e,-t,a,r,1),p("x","z","y",1,1,t,n,e,s,a,2),p("x","z","y",1,-1,t,n,-e,s,a,3),p("x","y","z",1,-1,t,e,n,s,r,4),p("x","y","z",-1,-1,t,e,-n,s,r,5),this.setIndex(l),this.setAttribute("position",new Pe(c,3)),this.setAttribute("normal",new Pe(h,3)),this.setAttribute("uv",new Pe(d,2));function p(x,f,_,y,w,M,A,C,v,b,D){let E=M/v,P=A/b,I=M/2,F=A/2,L=C/2,V=v+1,G=b+1,H=0,st=0,q=new O;for(let Q=0;Q<G;Q++){let it=Q*P-F;for(let St=0;St<V;St++){let Ot=St*E-I;q[x]=Ot*y,q[f]=it*w,q[_]=L,c.push(q.x,q.y,q.z),q[x]=0,q[f]=0,q[_]=C>0?1:-1,h.push(q.x,q.y,q.z),d.push(St/v),d.push(1-Q/b),H+=1}}for(let Q=0;Q<b;Q++)for(let it=0;it<v;it++){let St=u+it+V*Q,Ot=u+it+V*(Q+1),tt=u+(it+1)+V*(Q+1),dt=u+(it+1)+V*Q;l.push(St,Ot,dt),l.push(Ot,tt,dt),st+=6}o.addGroup(m,st,D),m+=st,u+=H}}copy(t){return super.copy(t),this.parameters=Object.assign({},t.parameters),this}static fromJSON(t){return new i(t.width,t.height,t.depth,t.widthSegments,t.heightSegments,t.depthSegments)}};var fr=class i extends ke{constructor(t=1,e=1,n=1,s=1){super(),this.type="PlaneGeometry",this.parameters={width:t,height:e,widthSegments:n,heightSegments:s};let r=t/2,a=e/2,o=Math.floor(n),l=Math.floor(s),c=o+1,h=l+1,d=t/o,u=e/l,m=[],p=[],x=[],f=[];for(let _=0;_<h;_++){let y=_*u-a;for(let w=0;w<c;w++){let M=w*d-r;p.push(M,-y,0),x.push(0,0,1),f.push(w/o),f.push(1-_/l)}}for(let _=0;_<l;_++)for(let y=0;y<o;y++){let w=y+c*_,M=y+c*(_+1),A=y+1+c*(_+1),C=y+1+c*_;m.push(w,M,C),m.push(M,A,C)}this.setIndex(m),this.setAttribute("position",new Pe(p,3)),this.setAttribute("normal",new Pe(x,3)),this.setAttribute("uv",new Pe(f,2))}copy(t){return super.copy(t),this.parameters=Object.assign({},t.parameters),this}static fromJSON(t){return new i(t.width,t.height,t.widthSegments,t.heightSegments)}};var pr=class extends ke{constructor(t=null){if(super(),this.type="WireframeGeometry",this.parameters={geometry:t},t!==null){let e=[],n=new Set,s=new O,r=new O;if(t.index!==null){let a=t.attributes.position,o=t.index,l=t.groups;l.length===0&&(l=[{start:0,count:o.count,materialIndex:0}]);for(let c=0,h=l.length;c<h;++c){let d=l[c],u=d.start,m=d.count;for(let p=u,x=u+m;p<x;p+=3)for(let f=0;f<3;f++){let _=o.getX(p+f),y=o.getX(p+(f+1)%3);s.fromBufferAttribute(a,_),r.fromBufferAttribute(a,y),Zh(s,r,n)===!0&&(e.push(s.x,s.y,s.z),e.push(r.x,r.y,r.z))}}}else{let a=t.attributes.position;for(let o=0,l=a.count/3;o<l;o++)for(let c=0;c<3;c++){let h=3*o+c,d=3*o+(c+1)%3;s.fromBufferAttribute(a,h),r.fromBufferAttribute(a,d),Zh(s,r,n)===!0&&(e.push(s.x,s.y,s.z),e.push(r.x,r.y,r.z))}}this.setAttribute("position",new Pe(e,3))}}copy(t){return super.copy(t),this.parameters=Object.assign({},t.parameters),this}};function Zh(i,t,e){let n=`${i.x},${i.y},${i.z}-${t.x},${t.y},${t.z}`,s=`${t.x},${t.y},${t.z}-${i.x},${i.y},${i.z}`;return e.has(n)===!0||e.has(s)===!0?!1:(e.add(n),e.add(s),!0)}function qi(i){let t={};for(let e in i){t[e]={};for(let n in i[e]){let s=i[e][n];if(Jh(s))s.isRenderTargetTexture?(Ut("UniformsUtils: Textures of render targets cannot be cloned via cloneUniforms() or mergeUniforms()."),t[e][n]=null):t[e][n]=s.clone();else if(Array.isArray(s))if(Jh(s[0])){let r=[];for(let a=0,o=s.length;a<o;a++)r[a]=s[a].clone();t[e][n]=r}else t[e][n]=s.slice();else t[e][n]=s}}return t}function Ke(i){let t={};for(let e=0;e<i.length;e++){let n=qi(i[e]);for(let s in n)t[s]=n[s]}return t}function Jh(i){return i&&(i.isColor||i.isMatrix3||i.isMatrix4||i.isVector2||i.isVector3||i.isVector4||i.isTexture||i.isQuaternion)}function Ap(i){let t=[];for(let e=0;e<i.length;e++)t.push(i[e].clone());return t}function wc(i){let t=i.getRenderTarget();return t===null?i.outputColorSpace:t.isXRRenderTarget===!0?t.texture.colorSpace:Zt.workingColorSpace}var Or={clone:qi,merge:Ke},Tp=`void main() {
	gl_Position = projectionMatrix * modelViewMatrix * vec4( position, 1.0 );
}`,Cp=`void main() {
	gl_FragColor = vec4( 1.0, 0.0, 0.0, 1.0 );
}`,vn=class extends In{constructor(t){super(),this.isShaderMaterial=!0,this.type="ShaderMaterial",this.defines={},this.uniforms={},this.uniformsGroups=[],this.vertexShader=Tp,this.fragmentShader=Cp,this.linewidth=1,this.wireframe=!1,this.wireframeLinewidth=1,this.fog=!1,this.lights=!1,this.clipping=!1,this.forceSinglePass=!0,this.extensions={clipCullDistance:!1,multiDraw:!1},this.defaultAttributeValues={color:[1,1,1],uv:[0,0],uv1:[0,0]},this.index0AttributeName=void 0,this.uniformsNeedUpdate=!1,this.glslVersion=null,t!==void 0&&this.setValues(t)}copy(t){return super.copy(t),this.fragmentShader=t.fragmentShader,this.vertexShader=t.vertexShader,this.uniforms=qi(t.uniforms),this.uniformsGroups=Ap(t.uniformsGroups),this.defines=Object.assign({},t.defines),this.wireframe=t.wireframe,this.wireframeLinewidth=t.wireframeLinewidth,this.fog=t.fog,this.lights=t.lights,this.clipping=t.clipping,this.extensions=Object.assign({},t.extensions),this.glslVersion=t.glslVersion,this.defaultAttributeValues=Object.assign({},t.defaultAttributeValues),this.index0AttributeName=t.index0AttributeName,this.uniformsNeedUpdate=t.uniformsNeedUpdate,this}toJSON(t){let e=super.toJSON(t);e.glslVersion=this.glslVersion,e.uniforms={};for(let s in this.uniforms){let a=this.uniforms[s].value;a&&a.isTexture?e.uniforms[s]={type:"t",value:a.toJSON(t).uuid}:a&&a.isColor?e.uniforms[s]={type:"c",value:a.getHex()}:a&&a.isVector2?e.uniforms[s]={type:"v2",value:a.toArray()}:a&&a.isVector3?e.uniforms[s]={type:"v3",value:a.toArray()}:a&&a.isVector4?e.uniforms[s]={type:"v4",value:a.toArray()}:a&&a.isMatrix3?e.uniforms[s]={type:"m3",value:a.toArray()}:a&&a.isMatrix4?e.uniforms[s]={type:"m4",value:a.toArray()}:e.uniforms[s]={value:a}}Object.keys(this.defines).length>0&&(e.defines=this.defines),e.vertexShader=this.vertexShader,e.fragmentShader=this.fragmentShader,e.lights=this.lights,e.clipping=this.clipping;let n={};for(let s in this.extensions)this.extensions[s]===!0&&(n[s]=!0);return Object.keys(n).length>0&&(e.extensions=n),e}fromJSON(t,e){if(super.fromJSON(t,e),t.uniforms!==void 0)for(let n in t.uniforms){let s=t.uniforms[n];switch(this.uniforms[n]={},s.type){case"t":this.uniforms[n].value=e[s.value]||null;break;case"c":this.uniforms[n].value=new Ht().setHex(s.value);break;case"v2":this.uniforms[n].value=new Ft().fromArray(s.value);break;case"v3":this.uniforms[n].value=new O().fromArray(s.value);break;case"v4":this.uniforms[n].value=new re().fromArray(s.value);break;case"m3":this.uniforms[n].value=new Vt().fromArray(s.value);break;case"m4":this.uniforms[n].value=new Jt().fromArray(s.value);break;default:this.uniforms[n].value=s.value}}if(t.defines!==void 0&&(this.defines=t.defines),t.vertexShader!==void 0&&(this.vertexShader=t.vertexShader),t.fragmentShader!==void 0&&(this.fragmentShader=t.fragmentShader),t.glslVersion!==void 0&&(this.glslVersion=t.glslVersion),t.extensions!==void 0)for(let n in t.extensions)this.extensions[n]=t.extensions[n];return t.lights!==void 0&&(this.lights=t.lights),t.clipping!==void 0&&(this.clipping=t.clipping),this}},Ha=class extends vn{constructor(t){super(t),this.isRawShaderMaterial=!0,this.type="RawShaderMaterial"}},vi=class extends In{constructor(t){super(),this.isMeshStandardMaterial=!0,this.type="MeshStandardMaterial",this.defines={STANDARD:""},this.color=new Ht(16777215),this.roughness=1,this.metalness=0,this.map=null,this.lightMap=null,this.lightMapIntensity=1,this.aoMap=null,this.aoMapIntensity=1,this.emissive=new Ht(0),this.emissiveIntensity=1,this.emissiveMap=null,this.bumpMap=null,this.bumpScale=1,this.normalMap=null,this.normalMapType=Fr,this.normalScale=new Ft(1,1),this.displacementMap=null,this.displacementScale=1,this.displacementBias=0,this.roughnessMap=null,this.metalnessMap=null,this.alphaMap=null,this.envMap=null,this.envMapRotation=new kn,this.envMapIntensity=1,this.wireframe=!1,this.wireframeLinewidth=1,this.wireframeLinecap="round",this.wireframeLinejoin="round",this.flatShading=!1,this.fog=!0,this.setValues(t)}copy(t){return super.copy(t),this.defines={STANDARD:""},this.color.copy(t.color),this.roughness=t.roughness,this.metalness=t.metalness,this.map=t.map,this.lightMap=t.lightMap,this.lightMapIntensity=t.lightMapIntensity,this.aoMap=t.aoMap,this.aoMapIntensity=t.aoMapIntensity,this.emissive.copy(t.emissive),this.emissiveMap=t.emissiveMap,this.emissiveIntensity=t.emissiveIntensity,this.bumpMap=t.bumpMap,this.bumpScale=t.bumpScale,this.normalMap=t.normalMap,this.normalMapType=t.normalMapType,this.normalScale.copy(t.normalScale),this.displacementMap=t.displacementMap,this.displacementScale=t.displacementScale,this.displacementBias=t.displacementBias,this.roughnessMap=t.roughnessMap,this.metalnessMap=t.metalnessMap,this.alphaMap=t.alphaMap,this.envMap=t.envMap,this.envMapRotation.copy(t.envMapRotation),this.envMapIntensity=t.envMapIntensity,this.wireframe=t.wireframe,this.wireframeLinewidth=t.wireframeLinewidth,this.wireframeLinecap=t.wireframeLinecap,this.wireframeLinejoin=t.wireframeLinejoin,this.flatShading=t.flatShading,this.fog=t.fog,this}};var mr=class extends In{constructor(t){super(),this.isMeshLambertMaterial=!0,this.type="MeshLambertMaterial",this.color=new Ht(16777215),this.map=null,this.lightMap=null,this.lightMapIntensity=1,this.aoMap=null,this.aoMapIntensity=1,this.emissive=new Ht(0),this.emissiveIntensity=1,this.emissiveMap=null,this.bumpMap=null,this.bumpScale=1,this.normalMap=null,this.normalMapType=Fr,this.normalScale=new Ft(1,1),this.displacementMap=null,this.displacementScale=1,this.displacementBias=0,this.specularMap=null,this.alphaMap=null,this.envMap=null,this.envMapRotation=new kn,this.combine=no,this.reflectivity=1,this.envMapIntensity=1,this.refractionRatio=.98,this.wireframe=!1,this.wireframeLinewidth=1,this.wireframeLinecap="round",this.wireframeLinejoin="round",this.flatShading=!1,this.fog=!0,this.setValues(t)}copy(t){return super.copy(t),this.color.copy(t.color),this.map=t.map,this.lightMap=t.lightMap,this.lightMapIntensity=t.lightMapIntensity,this.aoMap=t.aoMap,this.aoMapIntensity=t.aoMapIntensity,this.emissive.copy(t.emissive),this.emissiveMap=t.emissiveMap,this.emissiveIntensity=t.emissiveIntensity,this.bumpMap=t.bumpMap,this.bumpScale=t.bumpScale,this.normalMap=t.normalMap,this.normalMapType=t.normalMapType,this.normalScale.copy(t.normalScale),this.displacementMap=t.displacementMap,this.displacementScale=t.displacementScale,this.displacementBias=t.displacementBias,this.specularMap=t.specularMap,this.alphaMap=t.alphaMap,this.envMap=t.envMap,this.envMapRotation.copy(t.envMapRotation),this.combine=t.combine,this.reflectivity=t.reflectivity,this.envMapIntensity=t.envMapIntensity,this.refractionRatio=t.refractionRatio,this.wireframe=t.wireframe,this.wireframeLinewidth=t.wireframeLinewidth,this.wireframeLinecap=t.wireframeLinecap,this.wireframeLinejoin=t.wireframeLinejoin,this.flatShading=t.flatShading,this.fog=t.fog,this}},Ga=class extends In{constructor(t){super(),this.isMeshDepthMaterial=!0,this.type="MeshDepthMaterial",this.depthPacking=Pu,this.map=null,this.alphaMap=null,this.displacementMap=null,this.displacementScale=1,this.displacementBias=0,this.wireframe=!1,this.wireframeLinewidth=1,this.setValues(t)}copy(t){return super.copy(t),this.depthPacking=t.depthPacking,this.map=t.map,this.alphaMap=t.alphaMap,this.displacementMap=t.displacementMap,this.displacementScale=t.displacementScale,this.displacementBias=t.displacementBias,this.wireframe=t.wireframe,this.wireframeLinewidth=t.wireframeLinewidth,this}},Wa=class extends In{constructor(t){super(),this.isMeshDistanceMaterial=!0,this.type="MeshDistanceMaterial",this.map=null,this.alphaMap=null,this.displacementMap=null,this.displacementScale=1,this.displacementBias=0,this.setValues(t)}copy(t){return super.copy(t),this.map=t.map,this.alphaMap=t.alphaMap,this.displacementMap=t.displacementMap,this.displacementScale=t.displacementScale,this.displacementBias=t.displacementBias,this}};function us(i,t){return!i||i.constructor===t?i:typeof t.BYTES_PER_ELEMENT=="number"?new t(i):Array.prototype.slice.call(i)}function xa(i){return i!==void 0&&i.inTangents!==void 0&&i.outTangents!==void 0}var yi=class{constructor(t,e,n,s){this.parameterPositions=t,this._cachedIndex=0,this.resultBuffer=s!==void 0?s:new e.constructor(n),this.sampleValues=e,this.valueSize=n,this.settings=null,this.DefaultSettings_={}}evaluate(t){let e=this.parameterPositions,n=this._cachedIndex,s=e[n],r=e[n-1];n:{t:{let a;e:{i:if(!(t<s)){for(let o=n+2;;){if(s===void 0){if(t<r)break i;return n=e.length,this._cachedIndex=n,this.copySampleValue_(n-1)}if(n===o)break;if(r=s,s=e[++n],t<s)break t}a=e.length;break e}if(!(t>=r)){let o=e[1];t<o&&(n=2,r=o);for(let l=n-2;;){if(r===void 0)return this._cachedIndex=0,this.copySampleValue_(0);if(n===l)break;if(s=r,r=e[--n-1],t>=r)break t}a=n,n=0;break e}break n}for(;n<a;){let o=n+a>>>1;t<e[o]?a=o:n=o+1}if(s=e[n],r=e[n-1],r===void 0)return this._cachedIndex=0,this.copySampleValue_(0);if(s===void 0)return n=e.length,this._cachedIndex=n,this.copySampleValue_(n-1)}this._cachedIndex=n,this.intervalChanged_(n,r,s)}return this.interpolate_(n,r,t,s)}getSettings_(){return this.settings||this.DefaultSettings_}copySampleValue_(t){let e=this.resultBuffer,n=this.sampleValues,s=this.valueSize,r=t*s;for(let a=0;a!==s;++a)e[a]=n[r+a];return e}interpolate_(){throw new Error("THREE.Interpolant: Call to abstract method.")}intervalChanged_(){}},$a=class extends yi{constructor(t,e,n,s){super(t,e,n,s),this._weightPrev=-0,this._offsetPrev=-0,this._weightNext=-0,this._offsetNext=-0,this.DefaultSettings_={endingStart:Vl,endingEnd:Vl}}intervalChanged_(t,e,n){let s=this.parameterPositions,r=t-2,a=t+1,o=s[r],l=s[a];if(o===void 0)switch(this.getSettings_().endingStart){case Hl:r=t,o=2*e-n;break;case Gl:r=s.length-2,o=e+s[r]-s[r+1];break;default:r=t,o=n}if(l===void 0)switch(this.getSettings_().endingEnd){case Hl:a=t,l=2*n-e;break;case Gl:a=1,l=n+s[1]-s[0];break;default:a=t-1,l=e}let c=(n-e)*.5,h=this.valueSize;this._weightPrev=c/(e-o),this._weightNext=c/(l-n),this._offsetPrev=r*h,this._offsetNext=a*h}interpolate_(t,e,n,s){let r=this.resultBuffer,a=this.sampleValues,o=this.valueSize,l=t*o,c=l-o,h=this._offsetPrev,d=this._offsetNext,u=this._weightPrev,m=this._weightNext,p=(n-e)/(s-e),x=p*p,f=x*p,_=-u*f+2*u*x-u*p,y=(1+u)*f+(-1.5-2*u)*x+(-.5+u)*p+1,w=(-1-m)*f+(1.5+m)*x+.5*p,M=m*f-m*x;for(let A=0;A!==o;++A)r[A]=_*a[h+A]+y*a[c+A]+w*a[l+A]+M*a[d+A];return r}},Xa=class extends yi{constructor(t,e,n,s){super(t,e,n,s)}interpolate_(t,e,n,s){let r=this.resultBuffer,a=this.sampleValues,o=this.valueSize,l=t*o,c=l-o,h=(n-e)/(s-e),d=1-h;for(let u=0;u!==o;++u)r[u]=a[c+u]*d+a[l+u]*h;return r}},qa=class extends yi{constructor(t,e,n,s){super(t,e,n,s)}interpolate_(t){return this.copySampleValue_(t-1)}},Ya=class extends yi{interpolate_(t,e,n,s){let r=this.resultBuffer,a=this.sampleValues,o=this.valueSize,l=t*o,c=l-o,h=this.inTangents,d=this.outTangents;if(!h||!d){let p=(n-e)/(s-e),x=1-p;for(let f=0;f!==o;++f)r[f]=a[c+f]*x+a[l+f]*p;return r}let u=o*2,m=t-1;for(let p=0;p!==o;++p){let x=a[c+p],f=a[l+p],_=m*u+p*2,y=d[_],w=d[_+1],M=t*u+p*2,A=h[M],C=h[M+1],v=Pp(n,e,y,A,s);r[p]=Gu(v,x,w,C,f)}return r}};function Gu(i,t,e,n,s){let r=1-i;return r*r*r*t+3*r*r*i*e+3*r*i*i*n+i*i*i*s}function Rp(i,t,e,n,s){let r=1-i;return 3*r*r*(e-t)+6*r*i*(n-e)+3*i*i*(s-n)}function Pp(i,t,e,n,s){let r=(i-t)/(s-t);for(let a=0;a<8;a++){let o=Gu(r,t,e,n,s)-i;if(Math.abs(o)<1e-10)break;let l=Rp(r,t,e,n,s);if(Math.abs(l)<1e-10)break;r=Math.max(0,Math.min(1,r-o/l))}return r}var fn=class{constructor(t,e,n,s){if(t===void 0)throw new Error("THREE.KeyframeTrack: track name is undefined");if(e===void 0||e.length===0)throw new Error("THREE.KeyframeTrack: no keyframes in track named "+t);this.name=t,this.times=us(e,this.TimeBufferType),this.values=us(n,this.ValueBufferType),this.setInterpolation(s||this.DefaultInterpolation)}static toJSON(t){let e=t.constructor,n;if(e.toJSON!==this.toJSON)n=e.toJSON(t);else{n={name:t.name,times:us(t.times,Array),values:us(t.values,Array)};let s=t.getInterpolation();s!==t.DefaultInterpolation&&(n.interpolation=s),xa(t.settings)&&(n.settings={inTangents:us(t.settings.inTangents,Array),outTangents:us(t.settings.outTangents,Array)})}return n.type=t.ValueTypeName,n}InterpolantFactoryMethodDiscrete(t){return new qa(this.times,this.values,this.getValueSize(),t)}InterpolantFactoryMethodLinear(t){return new Xa(this.times,this.values,this.getValueSize(),t)}InterpolantFactoryMethodSmooth(t){return new $a(this.times,this.values,this.getValueSize(),t)}InterpolantFactoryMethodBezier(t){let e=new Ya(this.times,this.values,this.getValueSize(),t);return this.settings&&(e.inTangents=this.settings.inTangents,e.outTangents=this.settings.outTangents),e}setInterpolation(t){let e;switch(t){case Qs:e=this.InterpolantFactoryMethodDiscrete;break;case Da:e=this.InterpolantFactoryMethodLinear;break;case Sa:e=this.InterpolantFactoryMethodSmooth;break;case zl:e=this.InterpolantFactoryMethodBezier;break}if(e===void 0){let n="unsupported interpolation for "+this.ValueTypeName+" keyframe track named "+this.name;if(this.createInterpolant===void 0)if(t!==this.DefaultInterpolation)this.setInterpolation(this.DefaultInterpolation);else throw new Error(n);return Ut("KeyframeTrack:",n),this}return this.createInterpolant=e,this}getInterpolation(){switch(this.createInterpolant){case this.InterpolantFactoryMethodDiscrete:return Qs;case this.InterpolantFactoryMethodLinear:return Da;case this.InterpolantFactoryMethodSmooth:return Sa;case this.InterpolantFactoryMethodBezier:return zl}}getValueSize(){return this.values.length/this.times.length}shift(t){if(t!==0){let e=this.times;for(let n=0,s=e.length;n!==s;++n)e[n]+=t;xa(this.settings)&&(jh(this.settings.inTangents,t),jh(this.settings.outTangents,t))}return this}scale(t){if(t!==1){let e=this.times;for(let n=0,s=e.length;n!==s;++n)e[n]*=t;xa(this.settings)&&(Kh(this.settings.inTangents,t),Kh(this.settings.outTangents,t))}return this}trim(t,e){let n=this.times,s=n.length,r=0,a=s-1;for(;r!==s&&n[r]<t;)++r;for(;a!==-1&&n[a]>e;)--a;if(++a,r!==0||a!==s){r>=a&&(a=Math.max(a,1),r=a-1);let o=this.getValueSize();this.times=n.slice(r,a),this.values=this.values.slice(r*o,a*o)}return this}validate(){let t=!0,e=this.getValueSize();e-Math.floor(e)!==0&&(zt("KeyframeTrack: Invalid value size in track.",this),t=!1);let n=this.times,s=this.values,r=n.length;r===0&&(zt("KeyframeTrack: Track is empty.",this),t=!1);let a=null;for(let o=0;o!==r;o++){let l=n[o];if(typeof l=="number"&&isNaN(l)){zt("KeyframeTrack: Time is not a valid number.",this,o,l),t=!1;break}if(a!==null&&a>l){zt("KeyframeTrack: Out of order keys.",this,o,l,a),t=!1;break}a=l}if(s!==void 0&&$f(s))for(let o=0,l=s.length;o!==l;++o){let c=s[o];if(isNaN(c)){zt("KeyframeTrack: Value is not a valid number.",this,o,c),t=!1;break}}return t}optimize(){let t=this.times.slice(),e=this.values.slice(),n=this.getValueSize(),s=this.getInterpolation()===Sa,r=t.length-1,a=1;for(let o=1;o<r;++o){let l=!1,c=t[o],h=t[o+1];if(c!==h&&(o!==1||c!==t[0]))if(s)l=!0;else{let d=o*n,u=d-n,m=d+n;for(let p=0;p!==n;++p){let x=e[d+p];if(x!==e[u+p]||x!==e[m+p]){l=!0;break}}}if(l){if(o!==a){t[a]=t[o];let d=o*n,u=a*n;for(let m=0;m!==n;++m)e[u+m]=e[d+m]}++a}}if(r>0){t[a]=t[r];for(let o=r*n,l=a*n,c=0;c!==n;++c)e[l+c]=e[o+c];++a}return a!==t.length?(this.times=t.slice(0,a),this.values=e.slice(0,a*n)):(this.times=t,this.values=e),this}clone(){let t=this.times.slice(),e=this.values.slice(),n=this.constructor,s=new n(this.name,t,e);return s.createInterpolant=this.createInterpolant,xa(this.settings)&&(s.settings={inTangents:this.settings.inTangents.slice(),outTangents:this.settings.outTangents.slice()}),s}};function jh(i,t){for(let e=0,n=i.length;e!==n;e+=2)i[e]+=t}function Kh(i,t){for(let e=0,n=i.length;e!==n;e+=2)i[e]*=t}fn.prototype.ValueTypeName="";fn.prototype.TimeBufferType=Float32Array;fn.prototype.ValueBufferType=Float32Array;fn.prototype.DefaultInterpolation=Da;var bi=class extends fn{constructor(t,e,n){super(t,e,n)}};bi.prototype.ValueTypeName="bool";bi.prototype.ValueBufferType=Array;bi.prototype.DefaultInterpolation=Qs;bi.prototype.InterpolantFactoryMethodLinear=void 0;bi.prototype.InterpolantFactoryMethodSmooth=void 0;var Za=class extends fn{constructor(t,e,n,s){super(t,e,n,s)}};Za.prototype.ValueTypeName="color";var Ja=class extends fn{constructor(t,e,n,s){super(t,e,n,s)}};Ja.prototype.ValueTypeName="number";var ja=class extends yi{constructor(t,e,n,s){super(t,e,n,s)}interpolate_(t,e,n,s){let r=this.resultBuffer,a=this.sampleValues,o=this.valueSize,l=(n-e)/(s-e),c=t*o;for(let h=c+o;c!==h;c+=4)xn.slerpFlat(r,0,a,c-o,a,c,l);return r}},gr=class extends fn{constructor(t,e,n,s){super(t,e,n,s)}InterpolantFactoryMethodLinear(t){return new ja(this.times,this.values,this.getValueSize(),t)}};gr.prototype.ValueTypeName="quaternion";gr.prototype.InterpolantFactoryMethodSmooth=void 0;var Si=class extends fn{constructor(t,e,n){super(t,e,n)}};Si.prototype.ValueTypeName="string";Si.prototype.ValueBufferType=Array;Si.prototype.DefaultInterpolation=Qs;Si.prototype.InterpolantFactoryMethodLinear=void 0;Si.prototype.InterpolantFactoryMethodSmooth=void 0;var Ka=class extends fn{constructor(t,e,n,s){super(t,e,n,s)}};Ka.prototype.ValueTypeName="vector";var Qa=class{constructor(t,e,n){let s=this,r=!1,a=0,o=0,l,c=[];this.onStart=void 0,this.onLoad=t,this.onProgress=e,this.onError=n,this._abortController=null,this.itemStart=function(h){o++,r===!1&&s.onStart!==void 0&&s.onStart(h,a,o),r=!0},this.itemEnd=function(h){a++,s.onProgress!==void 0&&s.onProgress(h,a,o),a===o&&(r=!1,s.onLoad!==void 0&&s.onLoad())},this.itemError=function(h){s.onError!==void 0&&s.onError(h)},this.resolveURL=function(h){return h=h.normalize("NFC"),l?l(h):h},this.setURLModifier=function(h){return l=h,this},this.addHandler=function(h,d){return c.push(h,d),this},this.removeHandler=function(h){let d=c.indexOf(h);return d!==-1&&c.splice(d,2),this},this.getHandler=function(h){for(let d=0,u=c.length;d<u;d+=2){let m=c[d],p=c[d+1];if(m.global&&(m.lastIndex=0),m.test(h))return p}return null},this.abort=function(){return this.abortController.abort(),this._abortController=null,this}}get abortController(){return this._abortController||(this._abortController=new AbortController),this._abortController}},Wu=new Qa,to=class{constructor(t){this.manager=t!==void 0?t:Wu,this.crossOrigin="anonymous",this.withCredentials=!1,this.path="",this.resourcePath="",this.requestHeader={},this.priority="auto",this.cache="default",typeof __THREE_DEVTOOLS__<"u"&&__THREE_DEVTOOLS__.dispatchEvent(new CustomEvent("observe",{detail:this}))}load(){}loadAsync(t,e){let n=this;return new Promise(function(s,r){n.load(t,s,e,r)})}parse(){}setCrossOrigin(t){return this.crossOrigin=t,this}setWithCredentials(t){return this.withCredentials=t,this}setPath(t){return this.path=t,this}setResourcePath(t){return this.resourcePath=t,this}setRequestHeader(t){return this.requestHeader=t,this}setPriority(t){return this.priority=t,this}setCache(t){return this.cache=t,this}abort(){return this}};to.DEFAULT_MATERIAL_NAME="__DEFAULT";var _r=class extends Ie{static registerNode(t){this.prototype._lightNode=t}constructor(t,e=1){super(),this.isLight=!0,this.type="Light",this.color=new Ht(t),this.intensity=e}copy(t,e){return super.copy(t,e),this.color.copy(t.color),this.intensity=t.intensity,this}toJSON(t){let e=super.toJSON(t);return e.object.color=this.color.getHex(),e.object.intensity=this.intensity,e}};var Bl=new Jt,Qh=new O,tu=new O,xr=class{constructor(t){this.camera=t,this.intensity=1,this.bias=0,this.biasNode=null,this.normalBias=0,this.radius=1,this.blurSamples=8,this.mapSize=new Ft(512,512),this.mapType=on,this.map=null,this.mapPass=null,this.matrix=new Jt,this.autoUpdate=!0,this.needsUpdate=!1,this._frustum=new zn,this._frameExtents=new Ft(1,1),this._viewportCount=1,this._viewports=[new re(0,0,1,1)]}getViewportCount(){return this._viewportCount}getCamera(){return this.camera}getFrustum(){return this._frustum}updateMatrices(t){let e=this.camera;Qh.setFromMatrixPosition(t.matrixWorld),e.position.copy(Qh),tu.setFromMatrixPosition(t.target.matrixWorld),e.lookAt(tu),e.updateMatrixWorld(),this._updateMatrix(e,this.matrix,this._frustum)}_updateMatrix(t,e,n,s){Bl.multiplyMatrices(t.projectionMatrix,t.matrixWorldInverse),n.setFromProjectionMatrix(Bl,t.coordinateSystem,t.reversedDepth);let r=this._frameExtents,a=s?s.z/r.x:1,o=s?s.w/r.y:1,l=s?s.x/r.x:0,c=s?s.y/r.y:0;t.coordinateSystem===xs||t.reversedDepth?e.set(.5*a,0,0,.5*a+l,0,.5*o,0,.5*o+c,0,0,1,0,0,0,0,1):e.set(.5*a,0,0,.5*a+l,0,.5*o,0,.5*o+c,0,0,.5,.5,0,0,0,1),e.multiply(Bl)}getViewport(t){return this._viewports[t]}getFrameExtents(){return this._frameExtents}dispose(){this.map&&this.map.dispose(),this.mapPass&&this.mapPass.dispose()}copy(t){return this.camera=t.camera.clone(),this.intensity=t.intensity,this.bias=t.bias,this.radius=t.radius,this.autoUpdate=t.autoUpdate,this.needsUpdate=t.needsUpdate,this.normalBias=t.normalBias,this.blurSamples=t.blurSamples,this.mapSize.copy(t.mapSize),this.mapType=t.mapType,this.biasNode=t.biasNode,this}clone(){return new this.constructor().copy(this)}toJSON(){let t={};return t.intensity=this.intensity,t.bias=this.bias,t.normalBias=this.normalBias,t.radius=this.radius,t.blurSamples=this.blurSamples,t.mapSize=this.mapSize.toArray(),t.mapType=this.mapType,t.camera=this.camera.toJSON(!1).object,delete t.camera.matrix,t}},va=new O,ya=new xn,On=new O,vr=class extends Ie{constructor(){super(),this.isCamera=!0,this.type="Camera",this.matrixWorldInverse=new Jt,this.projectionMatrix=new Jt,this.projectionMatrixInverse=new Jt,this.coordinateSystem=_n,this._reversedDepth=!1}get reversedDepth(){return this._reversedDepth}copy(t,e){return super.copy(t,e),this.matrixWorldInverse.copy(t.matrixWorldInverse),this.projectionMatrix.copy(t.projectionMatrix),this.projectionMatrixInverse.copy(t.projectionMatrixInverse),this.coordinateSystem=t.coordinateSystem,this}getWorldDirection(t){return super.getWorldDirection(t).negate()}updateMatrixWorld(t){super.updateMatrixWorld(t),this.matrixWorld.decompose(va,ya,On),On.x===1&&On.y===1&&On.z===1?this.matrixWorldInverse.copy(this.matrixWorld).invert():this.matrixWorldInverse.compose(va,ya,On.set(1,1,1)).invert()}updateWorldMatrix(t,e,n=!1){super.updateWorldMatrix(t,e,n),this.matrixWorld.decompose(va,ya,On),On.x===1&&On.y===1&&On.z===1?this.matrixWorldInverse.copy(this.matrixWorld).invert():this.matrixWorldInverse.compose(va,ya,On.set(1,1,1)).invert()}clone(){return new this.constructor().copy(this)}},gi=new O,eu=new Ft,nu=new Ft,Je=class extends vr{constructor(t=50,e=1,n=.1,s=2e3){super(),this.isPerspectiveCamera=!0,this.type="PerspectiveCamera",this.fov=t,this.zoom=1,this.near=n,this.far=s,this.focus=10,this.aspect=e,this.view=null,this.filmGauge=35,this.filmOffset=0,this.updateProjectionMatrix()}copy(t,e){return super.copy(t,e),this.fov=t.fov,this.zoom=t.zoom,this.near=t.near,this.far=t.far,this.focus=t.focus,this.aspect=t.aspect,this.view=t.view===null?null:Object.assign({},t.view),this.filmGauge=t.filmGauge,this.filmOffset=t.filmOffset,this}setFocalLength(t){let e=.5*this.getFilmHeight()/t;this.fov=ys*2*Math.atan(e),this.updateProjectionMatrix()}getFocalLength(){let t=Math.tan(js*.5*this.fov);return .5*this.getFilmHeight()/t}getEffectiveFOV(){return ys*2*Math.atan(Math.tan(js*.5*this.fov)/this.zoom)}getFilmWidth(){return this.filmGauge*Math.min(this.aspect,1)}getFilmHeight(){return this.filmGauge/Math.max(this.aspect,1)}getViewBounds(t,e,n){gi.set(-1,-1,.5).applyMatrix4(this.projectionMatrixInverse),e.set(gi.x,gi.y).multiplyScalar(-t/gi.z),gi.set(1,1,.5).applyMatrix4(this.projectionMatrixInverse),n.set(gi.x,gi.y).multiplyScalar(-t/gi.z)}getViewSize(t,e){return this.getViewBounds(t,eu,nu),e.subVectors(nu,eu)}setViewOffset(t,e,n,s,r,a){this.aspect=t/e,this.view===null&&(this.view={enabled:!0,fullWidth:1,fullHeight:1,offsetX:0,offsetY:0,width:1,height:1}),this.view.enabled=!0,this.view.fullWidth=t,this.view.fullHeight=e,this.view.offsetX=n,this.view.offsetY=s,this.view.width=r,this.view.height=a,this.updateProjectionMatrix()}clearViewOffset(){this.view!==null&&(this.view.enabled=!1),this.updateProjectionMatrix()}updateProjectionMatrix(){let t=this.near,e=t*Math.tan(js*.5*this.fov)/this.zoom,n=2*e,s=this.aspect*n,r=-.5*s,a=this.view;if(this.view!==null&&this.view.enabled){let l=a.fullWidth,c=a.fullHeight;r+=a.offsetX*s/l,e-=a.offsetY*n/c,s*=a.width/l,n*=a.height/c}let o=this.filmOffset;o!==0&&(r+=t*o/this.getFilmWidth()),this.projectionMatrix.makePerspective(r,r+s,e,e-n,t,this.far,this.coordinateSystem,this.reversedDepth),this.projectionMatrixInverse.copy(this.projectionMatrix).invert()}toJSON(t){let e=super.toJSON(t);return e.object.fov=this.fov,e.object.zoom=this.zoom,e.object.near=this.near,e.object.far=this.far,e.object.focus=this.focus,e.object.aspect=this.aspect,this.view!==null&&(e.object.view=Object.assign({},this.view)),e.object.filmGauge=this.filmGauge,e.object.filmOffset=this.filmOffset,e}};var $l=class extends xr{constructor(){super(new Je(90,1,.5,500)),this.isPointLightShadow=!0}},yr=class extends _r{constructor(t,e,n=0,s=2){super(t,e),this.isPointLight=!0,this.type="PointLight",this.distance=n,this.decay=s,this.shadow=new $l}get power(){return this.intensity*4*Math.PI}set power(t){this.intensity=t/(4*Math.PI)}dispose(){super.dispose(),this.shadow.dispose()}copy(t,e){return super.copy(t,e),this.distance=t.distance,this.decay=t.decay,this.shadow=t.shadow.clone(),this}toJSON(t){let e=super.toJSON(t);return e.object.distance=this.distance,e.object.decay=this.decay,e.object.shadow=this.shadow.toJSON(),e}},br=class extends vr{constructor(t=-1,e=1,n=1,s=-1,r=.1,a=2e3){super(),this.isOrthographicCamera=!0,this.type="OrthographicCamera",this.zoom=1,this.view=null,this.left=t,this.right=e,this.top=n,this.bottom=s,this.near=r,this.far=a,this.updateProjectionMatrix()}copy(t,e){return super.copy(t,e),this.left=t.left,this.right=t.right,this.top=t.top,this.bottom=t.bottom,this.near=t.near,this.far=t.far,this.zoom=t.zoom,this.view=t.view===null?null:Object.assign({},t.view),this}setViewOffset(t,e,n,s,r,a){this.view===null&&(this.view={enabled:!0,fullWidth:1,fullHeight:1,offsetX:0,offsetY:0,width:1,height:1}),this.view.enabled=!0,this.view.fullWidth=t,this.view.fullHeight=e,this.view.offsetX=n,this.view.offsetY=s,this.view.width=r,this.view.height=a,this.updateProjectionMatrix()}clearViewOffset(){this.view!==null&&(this.view.enabled=!1),this.updateProjectionMatrix()}updateProjectionMatrix(){let t=(this.right-this.left)/(2*this.zoom),e=(this.top-this.bottom)/(2*this.zoom),n=(this.right+this.left)/2,s=(this.top+this.bottom)/2,r=n-t,a=n+t,o=s+e,l=s-e;if(this.view!==null&&this.view.enabled){let c=(this.right-this.left)/this.view.fullWidth/this.zoom,h=(this.top-this.bottom)/this.view.fullHeight/this.zoom;r+=c*this.view.offsetX,a=r+c*this.view.width,o-=h*this.view.offsetY,l=o-h*this.view.height}this.projectionMatrix.makeOrthographic(r,a,o,l,this.near,this.far,this.coordinateSystem,this.reversedDepth),this.projectionMatrixInverse.copy(this.projectionMatrix).invert()}toJSON(t){let e=super.toJSON(t);return e.object.zoom=this.zoom,e.object.left=this.left,e.object.right=this.right,e.object.top=this.top,e.object.bottom=this.bottom,e.object.near=this.near,e.object.far=this.far,this.view!==null&&(e.object.view=Object.assign({},this.view)),e}},Xl=class extends xr{constructor(){super(new br(-5,5,5,-5,.5,500)),this.isDirectionalLightShadow=!0}},Ts=class extends _r{constructor(t,e){super(t,e),this.isDirectionalLight=!0,this.type="DirectionalLight",this.position.copy(Ie.DEFAULT_UP),this.updateMatrix(),this.target=new Ie,this.shadow=new Xl}dispose(){super.dispose(),this.shadow.dispose()}copy(t){return super.copy(t),this.target=t.target.clone(),this.shadow=t.shadow.clone(),this}toJSON(t){let e=super.toJSON(t);return e.object.shadow=this.shadow.toJSON(),e.object.target=this.target.uuid,e}};var Sr=class extends ke{constructor(){super(),this.isInstancedBufferGeometry=!0,this.type="InstancedBufferGeometry",this.instanceCount=1/0}copy(t){return super.copy(t),this.instanceCount=t.instanceCount,this}toJSON(){let t=super.toJSON();return t.instanceCount=this.instanceCount,t.isInstancedBufferGeometry=!0,t}};var ds=-90,fs=1,Cs=class extends Ie{constructor(t,e,n){super(),this.type="CubeCamera",this.renderTarget=n,this.coordinateSystem=null,this.activeMipmapLevel=0;let s=new Je(ds,fs,t,e);s.layers=this.layers,this.add(s);let r=new Je(ds,fs,t,e);r.layers=this.layers,this.add(r);let a=new Je(ds,fs,t,e);a.layers=this.layers,this.add(a);let o=new Je(ds,fs,t,e);o.layers=this.layers,this.add(o);let l=new Je(ds,fs,t,e);l.layers=this.layers,this.add(l);let c=new Je(ds,fs,t,e);c.layers=this.layers,this.add(c)}updateCoordinateSystem(){let t=this.coordinateSystem,e=this.children.concat(),[n,s,r,a,o,l]=e;for(let c of e)this.remove(c);if(t===_n)n.up.set(0,1,0),n.lookAt(1,0,0),s.up.set(0,1,0),s.lookAt(-1,0,0),r.up.set(0,0,-1),r.lookAt(0,1,0),a.up.set(0,0,1),a.lookAt(0,-1,0),o.up.set(0,1,0),o.lookAt(0,0,1),l.up.set(0,1,0),l.lookAt(0,0,-1);else if(t===xs)n.up.set(0,-1,0),n.lookAt(-1,0,0),s.up.set(0,-1,0),s.lookAt(1,0,0),r.up.set(0,0,1),r.lookAt(0,1,0),a.up.set(0,0,-1),a.lookAt(0,-1,0),o.up.set(0,-1,0),o.lookAt(0,0,1),l.up.set(0,-1,0),l.lookAt(0,0,-1);else throw new Error("THREE.CubeCamera.updateCoordinateSystem(): Invalid coordinate system: "+t);for(let c of e)this.add(c),c.updateMatrixWorld()}update(t,e){this.parent===null&&this.updateMatrixWorld();let{renderTarget:n,activeMipmapLevel:s}=this;this.coordinateSystem!==t.coordinateSystem&&(this.coordinateSystem=t.coordinateSystem,this.updateCoordinateSystem());let[r,a,o,l,c,h]=this.children,d=t.getRenderTarget(),u=t.getActiveCubeFace(),m=t.getActiveMipmapLevel(),p=t.xr.enabled;t.xr.enabled=!1;let x=n.texture.mipmapsAutoUpdate;n.texture.mipmapsAutoUpdate=!1;let f=!1;t.isWebGLRenderer===!0?f=t.state.buffers.depth.getReversed():f=t.reversedDepthBuffer,t.setRenderTarget(n,0,s),f&&t.autoClear===!1&&t.clearDepth(),t.render(e,r),t.setRenderTarget(n,1,s),f&&t.autoClear===!1&&t.clearDepth(),t.render(e,a),t.setRenderTarget(n,2,s),f&&t.autoClear===!1&&t.clearDepth(),t.render(e,o),t.setRenderTarget(n,3,s),f&&t.autoClear===!1&&t.clearDepth(),t.render(e,l),t.setRenderTarget(n,4,s),f&&t.autoClear===!1&&t.clearDepth(),t.render(e,c),n.texture.mipmapsAutoUpdate=x,t.setRenderTarget(n,5,s),f&&t.autoClear===!1&&t.clearDepth(),t.render(e,h),t.setRenderTarget(d,u,m),t.xr.enabled=p,n.texture.needsPMREMUpdate=!0}},eo=class extends Je{constructor(t=[]){super(),this.isArrayCamera=!0,this.isMultiViewCamera=!1,this.cameras=t,this.perCameraFrustumCulled=!1}};var Ec="\\[\\]\\.:\\/",Ip=new RegExp("["+Ec+"]","g"),Ac="[^"+Ec+"]",Lp="[^"+Ec.replace("\\.","")+"]",Dp=/((?:WC+[\/:])*)/.source.replace("WC",Ac),Np=/(WCOD+)?/.source.replace("WCOD",Lp),Up=/(?:\.(WC+)(?:\[(.+)\])?)?/.source.replace("WC",Ac),Fp=/\.(WC+)(?:\[(.+)\])?/.source.replace("WC",Ac),Op=new RegExp("^"+Dp+Np+Up+Fp+"$"),Bp=["material","materials","bones","map"],ql=class{constructor(t,e,n){let s=n||ge.parseTrackName(e);this._targetGroup=t,this._bindings=t.subscribe_(e,s)}getValue(t,e){this.bind();let n=this._targetGroup.nCachedObjects_,s=this._bindings[n];s!==void 0&&s.getValue(t,e)}setValue(t,e){let n=this._bindings;for(let s=this._targetGroup.nCachedObjects_,r=n.length;s!==r;++s)n[s].setValue(t,e)}bind(){let t=this._bindings;for(let e=this._targetGroup.nCachedObjects_,n=t.length;e!==n;++e)t[e].bind()}unbind(){let t=this._bindings;for(let e=this._targetGroup.nCachedObjects_,n=t.length;e!==n;++e)t[e].unbind()}},ge=class i{constructor(t,e,n){this.path=e,this.parsedPath=n||i.parseTrackName(e),this.node=i.findNode(t,this.parsedPath.nodeName),this.rootNode=t,this.getValue=this._getValue_unbound,this.setValue=this._setValue_unbound}static create(t,e,n){return t&&t.isAnimationObjectGroup?new i.Composite(t,e,n):new i(t,e,n)}static sanitizeNodeName(t){return t.replace(/\s/g,"_").replace(Ip,"")}static parseTrackName(t){let e=Op.exec(t);if(e===null)throw new Error("THREE.PropertyBinding: Cannot parse trackName: "+t);let n={nodeName:e[2],objectName:e[3],objectIndex:e[4],propertyName:e[5],propertyIndex:e[6]},s=n.nodeName&&n.nodeName.lastIndexOf(".");if(s!==void 0&&s!==-1){let r=n.nodeName.substring(s+1);Bp.indexOf(r)!==-1&&(n.nodeName=n.nodeName.substring(0,s),n.objectName=r)}if(n.propertyName===null||n.propertyName.length===0)throw new Error("THREE.PropertyBinding: can not parse propertyName from trackName: "+t);return n}static findNode(t,e){if(e===void 0||e===""||e==="."||e===-1||e===t.name||e===t.uuid)return t;if(t.skeleton){let n=t.skeleton.getBoneByName(e);if(n!==void 0)return n}if(t.children){let n=function(r){for(let a=0;a<r.length;a++){let o=r[a];if(o.name===e||o.uuid===e)return o;let l=n(o.children);if(l)return l}return null},s=n(t.children);if(s)return s}return null}_getValue_unavailable(){}_setValue_unavailable(){}_getValue_direct(t,e){t[e]=this.targetObject[this.propertyName]}_getValue_array(t,e){let n=this.resolvedProperty;for(let s=0,r=n.length;s!==r;++s)t[e++]=n[s]}_getValue_arrayElement(t,e){t[e]=this.resolvedProperty[this.propertyIndex]}_getValue_toArray(t,e){this.resolvedProperty.toArray(t,e)}_setValue_direct(t,e){this.targetObject[this.propertyName]=t[e]}_setValue_direct_setNeedsUpdate(t,e){this.targetObject[this.propertyName]=t[e],this.targetObject.needsUpdate=!0}_setValue_direct_setMatrixWorldNeedsUpdate(t,e){this.targetObject[this.propertyName]=t[e],this.targetObject.matrixWorldNeedsUpdate=!0}_setValue_array(t,e){let n=this.resolvedProperty;for(let s=0,r=n.length;s!==r;++s)n[s]=t[e++]}_setValue_array_setNeedsUpdate(t,e){let n=this.resolvedProperty;for(let s=0,r=n.length;s!==r;++s)n[s]=t[e++];this.targetObject.needsUpdate=!0}_setValue_array_setMatrixWorldNeedsUpdate(t,e){let n=this.resolvedProperty;for(let s=0,r=n.length;s!==r;++s)n[s]=t[e++];this.targetObject.matrixWorldNeedsUpdate=!0}_setValue_arrayElement(t,e){this.resolvedProperty[this.propertyIndex]=t[e]}_setValue_arrayElement_setNeedsUpdate(t,e){this.resolvedProperty[this.propertyIndex]=t[e],this.targetObject.needsUpdate=!0}_setValue_arrayElement_setMatrixWorldNeedsUpdate(t,e){this.resolvedProperty[this.propertyIndex]=t[e],this.targetObject.matrixWorldNeedsUpdate=!0}_setValue_fromArray(t,e){this.resolvedProperty.fromArray(t,e)}_setValue_fromArray_setNeedsUpdate(t,e){this.resolvedProperty.fromArray(t,e),this.targetObject.needsUpdate=!0}_setValue_fromArray_setMatrixWorldNeedsUpdate(t,e){this.resolvedProperty.fromArray(t,e),this.targetObject.matrixWorldNeedsUpdate=!0}_getValue_unbound(t,e){this.bind(),this.getValue(t,e)}_setValue_unbound(t,e){this.bind(),this.setValue(t,e)}bind(){let t=this.node,e=this.parsedPath,n=e.objectName,s=e.propertyName,r=e.propertyIndex;if(t||(t=i.findNode(this.rootNode,e.nodeName),this.node=t),this.getValue=this._getValue_unavailable,this.setValue=this._setValue_unavailable,!t){Ut("PropertyBinding: No target node found for track: "+this.path+".");return}if(n){let c=e.objectIndex;switch(n){case"materials":if(!t.material){zt("PropertyBinding: Can not bind to material as node does not have a material.",this);return}if(!t.material.materials){zt("PropertyBinding: Can not bind to material.materials as node.material does not have a materials array.",this);return}t=t.material.materials;break;case"bones":if(!t.skeleton){zt("PropertyBinding: Can not bind to bones as node does not have a skeleton.",this);return}t=t.skeleton.bones;for(let h=0;h<t.length;h++)if(t[h].name===c){c=h;break}break;case"map":if("map"in t){t=t.map;break}if(!t.material){zt("PropertyBinding: Can not bind to material as node does not have a material.",this);return}if(!t.material.map){zt("PropertyBinding: Can not bind to material.map as node.material does not have a map.",this);return}t=t.material.map;break;default:if(t[n]===void 0){zt("PropertyBinding: Can not bind to objectName of node undefined.",this);return}t=t[n]}if(c!==void 0){if(t[c]===void 0){zt("PropertyBinding: Trying to bind to objectIndex of objectName, but is undefined.",this,t);return}t=t[c]}}let a=t[s];if(a===void 0){let c=e.nodeName;zt("PropertyBinding: Trying to update property for track: "+c+"."+s+" but it wasn't found.",t);return}let o=this.Versioning.None;this.targetObject=t,t.isMaterial===!0?o=this.Versioning.NeedsUpdate:t.isObject3D===!0&&(o=this.Versioning.MatrixWorldNeedsUpdate);let l=this.BindingType.Direct;if(r!==void 0){if(s==="morphTargetInfluences"){if(!t.geometry){zt("PropertyBinding: Can not bind to morphTargetInfluences because node does not have a geometry.",this);return}if(!t.geometry.morphAttributes){zt("PropertyBinding: Can not bind to morphTargetInfluences because node does not have a geometry.morphAttributes.",this);return}t.morphTargetDictionary[r]!==void 0&&(r=t.morphTargetDictionary[r])}l=this.BindingType.ArrayElement,this.resolvedProperty=a,this.propertyIndex=r}else a.fromArray!==void 0&&a.toArray!==void 0?(l=this.BindingType.HasFromToArray,this.resolvedProperty=a):Array.isArray(a)?(l=this.BindingType.EntireArray,this.resolvedProperty=a):this.propertyName=s;this.getValue=this.GetterByBindingType[l],this.setValue=this.SetterByBindingTypeAndVersioning[l][o]}unbind(){this.node=null,this.getValue=this._getValue_unbound,this.setValue=this._setValue_unbound}};ge.Composite=ql;ge.prototype.BindingType={Direct:0,EntireArray:1,ArrayElement:2,HasFromToArray:3};ge.prototype.Versioning={None:0,NeedsUpdate:1,MatrixWorldNeedsUpdate:2};ge.prototype.GetterByBindingType=[ge.prototype._getValue_direct,ge.prototype._getValue_array,ge.prototype._getValue_arrayElement,ge.prototype._getValue_toArray];ge.prototype.SetterByBindingTypeAndVersioning=[[ge.prototype._setValue_direct,ge.prototype._setValue_direct_setNeedsUpdate,ge.prototype._setValue_direct_setMatrixWorldNeedsUpdate],[ge.prototype._setValue_array,ge.prototype._setValue_array_setNeedsUpdate,ge.prototype._setValue_array_setMatrixWorldNeedsUpdate],[ge.prototype._setValue_arrayElement,ge.prototype._setValue_arrayElement_setNeedsUpdate,ge.prototype._setValue_arrayElement_setMatrixWorldNeedsUpdate],[ge.prototype._setValue_fromArray,ge.prototype._setValue_fromArray_setNeedsUpdate,ge.prototype._setValue_fromArray_setMatrixWorldNeedsUpdate]];var $v=new Float32Array(1);var Mi=class extends Oa{constructor(t,e,n=1){super(t,e),this.isInstancedInterleavedBuffer=!0,this.meshPerAttribute=n}copy(t){return super.copy(t),this.meshPerAttribute=t.meshPerAttribute,this}clone(t){let e=super.clone(t);return e.meshPerAttribute=this.meshPerAttribute,e}toJSON(t){let e=super.toJSON(t);return e.isInstancedInterleavedBuffer=!0,e.meshPerAttribute=this.meshPerAttribute,e}};var iu=new Jt,Mr=class{constructor(t,e,n=0,s=1/0){this.ray=new ni(t,e),this.near=n,this.far=s,this.camera=null,this.layers=new Ss,this.params={Mesh:{},Line:{threshold:1},LOD:{},Points:{threshold:1},Sprite:{}}}set(t,e){this.ray.set(t,e)}setFromCamera(t,e){e.isPerspectiveCamera?(this.ray.origin.setFromMatrixPosition(e.matrixWorld),this.ray.direction.set(t.x,t.y,.5).unproject(e).sub(this.ray.origin).normalize(),this.camera=e):e.isOrthographicCamera?(this.ray.origin.set(t.x,t.y,e.projectionMatrix.elements[14]).unproject(e),this.ray.direction.set(0,0,-1).transformDirection(e.matrixWorld),this.camera=e):zt("Raycaster: Unsupported camera type: "+e.type)}setFromXRController(t){return iu.identity().extractRotation(t.matrixWorld),this.ray.origin.setFromMatrixPosition(t.matrixWorld),this.ray.direction.set(0,0,-1).applyMatrix4(iu),this}intersectObject(t,e=!0,n=[]){return Yl(t,this,n,e),n.sort(su),n}intersectObjects(t,e=!0,n=[]){for(let s=0,r=t.length;s<r;s++)Yl(t[s],this,n,e);return n.sort(su),n}};function su(i,t){return i.distance-t.distance}function Yl(i,t,e,n){let s=!0;if(i.layers.test(t.layers)&&i.raycast(t,e)===!1&&(s=!1),s===!0&&n===!0){let r=i.children;for(let a=0,o=r.length;a<o;a++)Yl(r[a],t,e,!0)}}var Zl=class{static{this.prototype.isMatrix2=!0}constructor(t,e,n,s){this.elements=[1,0,0,1],t!==void 0&&this.set(t,e,n,s)}identity(){return this.set(1,0,0,1),this}fromArray(t,e=0){for(let n=0;n<4;n++)this.elements[n]=t[n+e];return this}set(t,e,n,s){let r=this.elements;return r[0]=t,r[2]=e,r[1]=n,r[3]=s,this}};var ru=new O,ba=new O,ps=new O,ms=new O,kl=new O,kp=new O,zp=new O,wr=class{constructor(t=new O,e=new O){this.start=t,this.end=e}set(t,e){return this.start.copy(t),this.end.copy(e),this}copy(t){return this.start.copy(t.start),this.end.copy(t.end),this}getCenter(t){return t.addVectors(this.start,this.end).multiplyScalar(.5)}delta(t){return t.subVectors(this.end,this.start)}distanceSq(){return this.start.distanceToSquared(this.end)}distance(){return this.start.distanceTo(this.end)}at(t,e){return this.delta(e).multiplyScalar(t).add(this.start)}closestPointToPointParameter(t,e){ru.subVectors(t,this.start),ba.subVectors(this.end,this.start);let n=ba.dot(ba);if(n===0)return 0;let r=ba.dot(ru)/n;return e&&(r=Wt(r,0,1)),r}closestPointToPoint(t,e,n){let s=this.closestPointToPointParameter(t,e);return this.delta(n).multiplyScalar(s).add(this.start)}distanceSqToLine3(t,e=kp,n=zp){let s=10000000000000001e-32,r,a,o=this.start,l=t.start,c=this.end,h=t.end;ps.subVectors(c,o),ms.subVectors(h,l),kl.subVectors(o,l);let d=ps.dot(ps),u=ms.dot(ms),m=ms.dot(kl);if(d<=s&&u<=s)return e.copy(o),n.copy(l),e.distanceToSquared(n);if(d<=s)r=0,a=m/u,a=Wt(a,0,1);else{let p=ps.dot(kl);if(u<=s)a=0,r=Wt(-p/d,0,1);else{let x=ps.dot(ms),f=d*u-x*x;f!==0?r=Wt((x*m-p*u)/f,0,1):r=0,a=(x*r+m)/u,a<0?(a=0,r=Wt(-p/d,0,1)):a>1&&(a=1,r=Wt((x-p)/d,0,1))}}return e.copy(o).addScaledVector(ps,r),n.copy(l).addScaledVector(ms,a),e.distanceToSquared(n)}applyMatrix4(t){return this.start.applyMatrix4(t),this.end.applyMatrix4(t),this}equals(t){return t.start.equals(this.start)&&t.end.equals(this.end)}clone(){return new this.constructor().copy(this)}};var Er=class extends Es{constructor(t,e=16776960){let n=new Uint16Array([0,1,1,2,2,3,3,0,4,5,5,6,6,7,7,4,0,4,1,5,2,6,3,7]),s=[1,1,1,-1,1,1,-1,-1,1,1,-1,1,1,1,-1,-1,1,-1,-1,-1,-1,1,-1,-1],r=new ke;r.setIndex(new Ae(n,1)),r.setAttribute("position",new Pe(s,3)),super(r,new Hi({color:e,toneMapped:!1})),this.box=t,this.type="Box3Helper",this.geometry.computeBoundingSphere()}updateMatrixWorld(t){let e=this.box;e.isEmpty()||(e.getCenter(this.position),e.getSize(this.scale),this.scale.multiplyScalar(.5),super.updateMatrixWorld(t))}dispose(){super.dispose(),this.geometry.dispose(),this.material.dispose()}};var Ar=class extends Rn{constructor(t,e=null){super(),this.object=t,this.domElement=e,this.enabled=!0,this.state=-1,this.keys={},this.mouseButtons={LEFT:null,MIDDLE:null,RIGHT:null},this.touches={ONE:null,TWO:null}}connect(t){this.domElement!==null&&this.disconnect(),this.domElement=t}disconnect(){}dispose(){}update(){}};function Tc(i,t,e,n){let s=Vp(n);switch(e){case fc:return i*t;case co:return i*t/s.components*s.byteLength;case ho:return i*t/s.components*s.byteLength;case Ai:return i*t*2/s.components*s.byteLength;case uo:return i*t*2/s.components*s.byteLength;case pc:return i*t*3/s.components*s.byteLength;case Nn:return i*t*4/s.components*s.byteLength;case fo:return i*t*4/s.components*s.byteLength;case Pr:case Ir:return Math.floor((i+3)/4)*Math.floor((t+3)/4)*8;case Lr:case Dr:return Math.floor((i+3)/4)*Math.floor((t+3)/4)*16;case mo:case _o:return Math.max(i,16)*Math.max(t,8)/4;case po:case go:return Math.max(i,8)*Math.max(t,8)/2;case xo:case vo:case bo:case So:return Math.floor((i+3)/4)*Math.floor((t+3)/4)*8;case yo:case Nr:case Mo:return Math.floor((i+3)/4)*Math.floor((t+3)/4)*16;case wo:return Math.floor((i+3)/4)*Math.floor((t+3)/4)*16;case Eo:return Math.floor((i+4)/5)*Math.floor((t+3)/4)*16;case Ao:return Math.floor((i+4)/5)*Math.floor((t+4)/5)*16;case To:return Math.floor((i+5)/6)*Math.floor((t+4)/5)*16;case Co:return Math.floor((i+5)/6)*Math.floor((t+5)/6)*16;case Ro:return Math.floor((i+7)/8)*Math.floor((t+4)/5)*16;case Po:return Math.floor((i+7)/8)*Math.floor((t+5)/6)*16;case Io:return Math.floor((i+7)/8)*Math.floor((t+7)/8)*16;case Lo:return Math.floor((i+9)/10)*Math.floor((t+4)/5)*16;case Do:return Math.floor((i+9)/10)*Math.floor((t+5)/6)*16;case No:return Math.floor((i+9)/10)*Math.floor((t+7)/8)*16;case Uo:return Math.floor((i+9)/10)*Math.floor((t+9)/10)*16;case Fo:return Math.floor((i+11)/12)*Math.floor((t+9)/10)*16;case Oo:return Math.floor((i+11)/12)*Math.floor((t+11)/12)*16;case Bo:case ko:case zo:return Math.ceil(i/4)*Math.ceil(t/4)*16;case Vo:case Ho:return Math.ceil(i/4)*Math.ceil(t/4)*8;case Ur:case Go:return Math.ceil(i/4)*Math.ceil(t/4)*16}throw new Error(`Unable to determine texture byte length for ${e} format.`)}function Vp(i){switch(i){case on:case cc:return{byteLength:1,components:1};case Ls:case hc:case Dn:return{byteLength:2,components:1};case oo:case lo:return{byteLength:2,components:4};case Ln:case ao:case yn:return{byteLength:4,components:1};case uc:case dc:return{byteLength:4,components:3}}throw new Error(`THREE.TextureUtils: Unknown texture type ${i}.`)}typeof __THREE_DEVTOOLS__<"u"&&__THREE_DEVTOOLS__.dispatchEvent(new CustomEvent("register",{detail:{revision:"187"}}));typeof window<"u"&&(window.__THREE__?Ut("WARNING: Multiple instances of Three.js being imported."):window.__THREE__="187");function dd(){let i=null,t=!1,e=null,n=null;function s(r,a){n=i.requestAnimationFrame(s),e(r,a)}return{start:function(){t!==!0&&e!==null&&i!==null&&(n=i.requestAnimationFrame(s),t=!0)},stop:function(){i!==null&&i.cancelAnimationFrame(n),t=!1},setAnimationLoop:function(r){e=r},setContext:function(r){i=r}}}function Gp(i){let t=new WeakMap;function e(o,l){let c=o.array,h=o.usage,d=c.byteLength,u=i.createBuffer();i.bindBuffer(l,u),i.bufferData(l,c,h),o.onUploadCallback();let m;if(c instanceof Float32Array)m=i.FLOAT;else if(typeof Float16Array<"u"&&c instanceof Float16Array)m=i.HALF_FLOAT;else if(c instanceof Uint16Array)o.isFloat16BufferAttribute?m=i.HALF_FLOAT:m=i.UNSIGNED_SHORT;else if(c instanceof Int16Array)m=i.SHORT;else if(c instanceof Uint32Array)m=i.UNSIGNED_INT;else if(c instanceof Int32Array)m=i.INT;else if(c instanceof Int8Array)m=i.BYTE;else if(c instanceof Uint8Array)m=i.UNSIGNED_BYTE;else if(c instanceof Uint8ClampedArray)m=i.UNSIGNED_BYTE;else throw new Error("THREE.WebGLAttributes: Unsupported buffer data format: "+c);return{buffer:u,type:m,bytesPerElement:c.BYTES_PER_ELEMENT,version:o.version,size:d}}function n(o,l,c){let h=l.array,d=l.updateRanges;if(i.bindBuffer(c,o),d.length===0)i.bufferSubData(c,0,h);else{d.sort((m,p)=>m.start-p.start);let u=0;for(let m=1;m<d.length;m++){let p=d[u],x=d[m];x.start<=p.start+p.count+1?p.count=Math.max(p.count,x.start+x.count-p.start):(++u,d[u]=x)}d.length=u+1;for(let m=0,p=d.length;m<p;m++){let x=d[m];i.bufferSubData(c,x.start*h.BYTES_PER_ELEMENT,h,x.start,x.count)}l.clearUpdateRanges()}l.onUploadCallback()}function s(o){return o.isInterleavedBufferAttribute&&(o=o.data),t.get(o)}function r(o){o.isInterleavedBufferAttribute&&(o=o.data);let l=t.get(o);l&&(i.deleteBuffer(l.buffer),t.delete(o))}function a(o,l){if(o.isInterleavedBufferAttribute&&(o=o.data),o.isGLBufferAttribute){let h=t.get(o);(!h||h.version<o.version)&&t.set(o,{buffer:o.buffer,type:o.type,bytesPerElement:o.elementSize,version:o.version});return}let c=t.get(o);if(c===void 0)t.set(o,e(o,l));else if(c.version<o.version){if(c.size!==o.array.byteLength)throw new Error("THREE.WebGLAttributes: The size of the buffer attribute's array buffer does not match the original size. Resizing buffer attributes is not supported.");n(c.buffer,o,l),c.version=o.version}}return{get:s,remove:r,update:a}}var Wp=`#ifdef USE_ALPHAHASH
	if ( diffuseColor.a < getAlphaHashThreshold( vPosition ) ) discard;
#endif`,$p=`#ifdef USE_ALPHAHASH
	const float ALPHA_HASH_SCALE = 0.05;
	float hash2D( vec2 value ) {
		return fract( 1.0e4 * sin( 17.0 * value.x + 0.1 * value.y ) * ( 0.1 + abs( sin( 13.0 * value.y + value.x ) ) ) );
	}
	float hash3D( vec3 value ) {
		return hash2D( vec2( hash2D( value.xy ), value.z ) );
	}
	float getAlphaHashThreshold( vec3 position ) {
		float maxDeriv = max(
			length( dFdx( position.xyz ) ),
			length( dFdy( position.xyz ) )
		);
		float pixScale = 1.0 / ( ALPHA_HASH_SCALE * maxDeriv );
		vec2 pixScales = vec2(
			exp2( floor( log2( pixScale ) ) ),
			exp2( ceil( log2( pixScale ) ) )
		);
		vec2 alpha = vec2(
			hash3D( floor( pixScales.x * position.xyz ) ),
			hash3D( floor( pixScales.y * position.xyz ) )
		);
		float lerpFactor = fract( log2( pixScale ) );
		float x = ( 1.0 - lerpFactor ) * alpha.x + lerpFactor * alpha.y;
		float a = min( lerpFactor, 1.0 - lerpFactor );
		vec3 cases = vec3(
			x * x / ( 2.0 * a * ( 1.0 - a ) ),
			( x - 0.5 * a ) / ( 1.0 - a ),
			1.0 - ( ( 1.0 - x ) * ( 1.0 - x ) / ( 2.0 * a * ( 1.0 - a ) ) )
		);
		float threshold = ( x < ( 1.0 - a ) )
			? ( ( x < a ) ? cases.x : cases.y )
			: cases.z;
		return clamp( threshold , 1.0e-6, 1.0 );
	}
#endif`,Xp=`#ifdef USE_ALPHAMAP
	diffuseColor.a *= texture2D( alphaMap, vAlphaMapUv ).g;
#endif`,qp=`#ifdef USE_ALPHAMAP
	uniform sampler2D alphaMap;
#endif`,Yp=`#ifdef USE_ALPHATEST
	#ifdef ALPHA_TO_COVERAGE
	diffuseColor.a = smoothstep( alphaTest, alphaTest + fwidth( diffuseColor.a ), diffuseColor.a );
	if ( diffuseColor.a == 0.0 ) discard;
	#else
	if ( diffuseColor.a < alphaTest ) discard;
	#endif
#endif`,Zp=`#ifdef USE_ALPHATEST
	uniform float alphaTest;
#endif`,Jp=`#ifdef USE_AOMAP
	float ambientOcclusion = ( texture2D( aoMap, vAoMapUv ).r - 1.0 ) * aoMapIntensity + 1.0;
	reflectedLight.indirectDiffuse *= ambientOcclusion;
	#if defined( USE_CLEARCOAT ) 
		clearcoatSpecularIndirect *= ambientOcclusion;
	#endif
	#if defined( USE_SHEEN ) 
		sheenSpecularIndirect *= ambientOcclusion;
	#endif
	#if defined( USE_ENVMAP ) && defined( STANDARD )
		float dotNV = saturate( dot( geometryNormal, geometryViewDir ) );
		reflectedLight.indirectSpecular *= computeSpecularOcclusion( dotNV, ambientOcclusion, material.roughness );
	#endif
#endif`,jp=`#ifdef USE_AOMAP
	uniform sampler2D aoMap;
	uniform float aoMapIntensity;
#endif`,Kp=`#ifdef USE_BATCHING
	#if ! defined( GL_ANGLE_multi_draw )
	#define gl_DrawID _gl_DrawID
	uniform int _gl_DrawID;
	#endif
	uniform highp sampler2D batchingTexture;
	uniform highp usampler2D batchingIdTexture;
	mat4 getBatchingMatrix( const in float i ) {
		int size = textureSize( batchingTexture, 0 ).x;
		int j = int( i ) * 4;
		int x = j % size;
		int y = j / size;
		vec4 v1 = texelFetch( batchingTexture, ivec2( x, y ), 0 );
		vec4 v2 = texelFetch( batchingTexture, ivec2( x + 1, y ), 0 );
		vec4 v3 = texelFetch( batchingTexture, ivec2( x + 2, y ), 0 );
		vec4 v4 = texelFetch( batchingTexture, ivec2( x + 3, y ), 0 );
		return mat4( v1, v2, v3, v4 );
	}
	float getIndirectIndex( const in int i ) {
		int size = textureSize( batchingIdTexture, 0 ).x;
		int x = i % size;
		int y = i / size;
		return float( texelFetch( batchingIdTexture, ivec2( x, y ), 0 ).r );
	}
#endif
#ifdef USE_BATCHING_COLOR
	uniform sampler2D batchingColorTexture;
	vec4 getBatchingColor( const in float i ) {
		int size = textureSize( batchingColorTexture, 0 ).x;
		int j = int( i );
		int x = j % size;
		int y = j / size;
		return texelFetch( batchingColorTexture, ivec2( x, y ), 0 );
	}
#endif`,Qp=`#ifdef USE_BATCHING
	mat4 batchingMatrix = getBatchingMatrix( getIndirectIndex( gl_DrawID ) );
#endif`,tm=`vec3 transformed = vec3( position );
#ifdef USE_ALPHAHASH
	vPosition = vec3( position );
#endif`,em=`vec3 objectNormal = vec3( normal );
#ifdef USE_TANGENT
	vec3 objectTangent = vec3( tangent.xyz );
#endif`,nm=`float G_BlinnPhong_Implicit( ) {
	return 0.25;
}
float D_BlinnPhong( const in float shininess, const in float dotNH ) {
	return RECIPROCAL_PI * ( shininess * 0.5 + 1.0 ) * pow( dotNH, shininess );
}
vec3 BRDF_BlinnPhong( const in vec3 lightDir, const in vec3 viewDir, const in vec3 normal, const in vec3 specularColor, const in float shininess ) {
	vec3 halfDir = normalize( lightDir + viewDir );
	float dotNH = saturate( dot( normal, halfDir ) );
	float dotVH = saturate( dot( viewDir, halfDir ) );
	vec3 F = F_Schlick( specularColor, 1.0, dotVH );
	float G = G_BlinnPhong_Implicit( );
	float D = D_BlinnPhong( shininess, dotNH );
	return F * ( G * D );
} // validated`,im=`#ifdef USE_IRIDESCENCE
	const mat3 XYZ_TO_REC709 = mat3(
		 3.2404542, -0.9692660,  0.0556434,
		-1.5371385,  1.8760108, -0.2040259,
		-0.4985314,  0.0415560,  1.0572252
	);
	vec3 Fresnel0ToIor( vec3 fresnel0 ) {
		vec3 sqrtF0 = sqrt( fresnel0 );
		return ( vec3( 1.0 ) + sqrtF0 ) / ( vec3( 1.0 ) - sqrtF0 );
	}
	vec3 IorToFresnel0( vec3 transmittedIor, float incidentIor ) {
		return pow2( ( transmittedIor - vec3( incidentIor ) ) / ( transmittedIor + vec3( incidentIor ) ) );
	}
	float IorToFresnel0( float transmittedIor, float incidentIor ) {
		return pow2( ( transmittedIor - incidentIor ) / ( transmittedIor + incidentIor ));
	}
	vec3 evalSensitivity( float OPD, vec3 shift ) {
		float phase = 2.0 * PI * OPD * 1.0e-9;
		vec3 val = vec3( 5.4856e-13, 4.4201e-13, 5.2481e-13 );
		vec3 pos = vec3( 1.6810e+06, 1.7953e+06, 2.2084e+06 );
		vec3 var = vec3( 4.3278e+09, 9.3046e+09, 6.6121e+09 );
		vec3 xyz = val * sqrt( 2.0 * PI * var ) * cos( pos * phase + shift ) * exp( - pow2( phase ) * var );
		xyz.x += 9.7470e-14 * sqrt( 2.0 * PI * 4.5282e+09 ) * cos( 2.2399e+06 * phase + shift[ 0 ] ) * exp( - 4.5282e+09 * pow2( phase ) );
		xyz /= 1.0685e-7;
		vec3 rgb = XYZ_TO_REC709 * xyz;
		return rgb;
	}
	vec3 evalIridescence( float outsideIOR, float eta2, float cosTheta1, float thinFilmThickness, vec3 baseF0 ) {
		vec3 I;
		float iridescenceIOR = mix( outsideIOR, eta2, smoothstep( 0.0, 0.03, thinFilmThickness ) );
		float sinTheta2Sq = pow2( outsideIOR / iridescenceIOR ) * ( 1.0 - pow2( cosTheta1 ) );
		float cosTheta2Sq = 1.0 - sinTheta2Sq;
		if ( cosTheta2Sq < 0.0 ) {
			return vec3( 1.0 );
		}
		float cosTheta2 = sqrt( cosTheta2Sq );
		float R0 = IorToFresnel0( iridescenceIOR, outsideIOR );
		float R12 = F_Schlick( R0, 1.0, cosTheta1 );
		float T121 = 1.0 - R12;
		float phi12 = 0.0;
		if ( iridescenceIOR < outsideIOR ) phi12 = PI;
		float phi21 = PI - phi12;
		vec3 baseIOR = Fresnel0ToIor( clamp( baseF0, 0.0, 0.9999 ) );		vec3 R1 = IorToFresnel0( baseIOR, iridescenceIOR );
		vec3 R23 = F_Schlick( R1, 1.0, cosTheta2 );
		vec3 phi23 = vec3( 0.0 );
		if ( baseIOR[ 0 ] < iridescenceIOR ) phi23[ 0 ] = PI;
		if ( baseIOR[ 1 ] < iridescenceIOR ) phi23[ 1 ] = PI;
		if ( baseIOR[ 2 ] < iridescenceIOR ) phi23[ 2 ] = PI;
		float OPD = 2.0 * iridescenceIOR * thinFilmThickness * cosTheta2;
		vec3 phi = vec3( phi21 ) + phi23;
		vec3 R123 = clamp( R12 * R23, 1e-5, 0.9999 );
		vec3 r123 = sqrt( R123 );
		vec3 Rs = pow2( T121 ) * R23 / ( vec3( 1.0 ) - R123 );
		vec3 C0 = R12 + Rs;
		I = C0;
		vec3 Cm = Rs - T121;
		for ( int m = 1; m <= 2; ++ m ) {
			Cm *= r123;
			vec3 Sm = 2.0 * evalSensitivity( float( m ) * OPD, float( m ) * phi );
			I += Cm * Sm;
		}
		return max( I, vec3( 0.0 ) );
	}
#endif`,sm=`#ifdef USE_BUMPMAP
	uniform sampler2D bumpMap;
	uniform float bumpScale;
	vec2 dHdxy_fwd() {
		vec2 dSTdx = dFdx( vBumpMapUv );
		vec2 dSTdy = dFdy( vBumpMapUv );
		float Hll = bumpScale * texture2D( bumpMap, vBumpMapUv ).x;
		float dBx = bumpScale * texture2D( bumpMap, vBumpMapUv + dSTdx ).x - Hll;
		float dBy = bumpScale * texture2D( bumpMap, vBumpMapUv + dSTdy ).x - Hll;
		return vec2( dBx, dBy );
	}
	vec3 perturbNormalArb( vec3 surf_pos, vec3 surf_norm, vec2 dHdxy, float faceDirection ) {
		vec3 vSigmaX = normalize( dFdx( surf_pos.xyz ) );
		vec3 vSigmaY = normalize( dFdy( surf_pos.xyz ) );
		vec3 vN = surf_norm;
		vec3 R1 = cross( vSigmaY, vN );
		vec3 R2 = cross( vN, vSigmaX );
		float fDet = dot( vSigmaX, R1 ) * faceDirection;
		vec3 vGrad = sign( fDet ) * ( dHdxy.x * R1 + dHdxy.y * R2 );
		return normalize( abs( fDet ) * surf_norm - vGrad );
	}
#endif`,rm=`#if NUM_CLIPPING_PLANES > 0
	vec4 plane;
	#ifdef ALPHA_TO_COVERAGE
		float distanceToPlane, distanceGradient;
		float clipOpacity = 1.0;
		#pragma unroll_loop_start
		for ( int i = 0; i < UNION_CLIPPING_PLANES; i ++ ) {
			plane = clippingPlanes[ i ];
			distanceToPlane = - dot( vClipPosition, plane.xyz ) + plane.w;
			distanceGradient = fwidth( distanceToPlane ) / 2.0;
			clipOpacity *= smoothstep( - distanceGradient, distanceGradient, distanceToPlane );
			if ( clipOpacity == 0.0 ) discard;
		}
		#pragma unroll_loop_end
		#if UNION_CLIPPING_PLANES < NUM_CLIPPING_PLANES
			float unionClipOpacity = 1.0;
			#pragma unroll_loop_start
			for ( int i = UNION_CLIPPING_PLANES; i < NUM_CLIPPING_PLANES; i ++ ) {
				plane = clippingPlanes[ i ];
				distanceToPlane = - dot( vClipPosition, plane.xyz ) + plane.w;
				distanceGradient = fwidth( distanceToPlane ) / 2.0;
				unionClipOpacity *= 1.0 - smoothstep( - distanceGradient, distanceGradient, distanceToPlane );
			}
			#pragma unroll_loop_end
			clipOpacity *= 1.0 - unionClipOpacity;
		#endif
		diffuseColor.a *= clipOpacity;
		if ( diffuseColor.a == 0.0 ) discard;
	#else
		#pragma unroll_loop_start
		for ( int i = 0; i < UNION_CLIPPING_PLANES; i ++ ) {
			plane = clippingPlanes[ i ];
			if ( dot( vClipPosition, plane.xyz ) > plane.w ) discard;
		}
		#pragma unroll_loop_end
		#if UNION_CLIPPING_PLANES < NUM_CLIPPING_PLANES
			bool clipped = true;
			#pragma unroll_loop_start
			for ( int i = UNION_CLIPPING_PLANES; i < NUM_CLIPPING_PLANES; i ++ ) {
				plane = clippingPlanes[ i ];
				clipped = ( dot( vClipPosition, plane.xyz ) > plane.w ) && clipped;
			}
			#pragma unroll_loop_end
			if ( clipped ) discard;
		#endif
	#endif
#endif`,am=`#if NUM_CLIPPING_PLANES > 0
	varying vec3 vClipPosition;
	uniform vec4 clippingPlanes[ NUM_CLIPPING_PLANES ];
#endif`,om=`#if NUM_CLIPPING_PLANES > 0
	varying vec3 vClipPosition;
#endif`,lm=`#if NUM_CLIPPING_PLANES > 0
	vClipPosition = - mvPosition.xyz;
#endif`,cm=`#if defined( USE_COLOR ) || defined( USE_COLOR_ALPHA )
	diffuseColor *= vColor;
#endif`,hm=`#if defined( USE_COLOR ) || defined( USE_COLOR_ALPHA )
	varying vec4 vColor;
#endif`,um=`#if defined( USE_COLOR ) || defined( USE_COLOR_ALPHA ) || defined( USE_INSTANCING_COLOR ) || defined( USE_BATCHING_COLOR )
	varying vec4 vColor;
#endif`,dm=`#if defined( USE_COLOR ) || defined( USE_COLOR_ALPHA ) || defined( USE_INSTANCING_COLOR ) || defined( USE_BATCHING_COLOR )
	vColor = vec4( 1.0 );
#endif
#ifdef USE_COLOR_ALPHA
	vColor *= color;
#elif defined( USE_COLOR )
	vColor.rgb *= color;
#endif
#ifdef USE_INSTANCING_COLOR
	vColor.rgb *= instanceColor.rgb;
#endif
#ifdef USE_BATCHING_COLOR
	vColor *= getBatchingColor( getIndirectIndex( gl_DrawID ) );
#endif`,fm=`#define PI 3.141592653589793
#define PI2 6.283185307179586
#define PI_HALF 1.5707963267948966
#define RECIPROCAL_PI 0.3183098861837907
#define RECIPROCAL_PI2 0.15915494309189535
#define EPSILON 1e-6
#ifndef saturate
#define saturate( a ) clamp( a, 0.0, 1.0 )
#endif
#define whiteComplement( a ) ( 1.0 - saturate( a ) )
float pow2( const in float x ) { return x*x; }
vec3 pow2( const in vec3 x ) { return x*x; }
float pow3( const in float x ) { return x*x*x; }
float pow4( const in float x ) { float x2 = x*x; return x2*x2; }
float max3( const in vec3 v ) { return max( max( v.x, v.y ), v.z ); }
float average( const in vec3 v ) { return dot( v, vec3( 0.3333333 ) ); }
highp float rand( const in vec2 uv ) {
	const highp float a = 12.9898, b = 78.233, c = 43758.5453;
	highp float dt = dot( uv.xy, vec2( a,b ) ), sn = mod( dt, PI );
	return fract( sin( sn ) * c );
}
#ifdef HIGH_PRECISION
	float precisionSafeLength( vec3 v ) { return length( v ); }
#else
	float precisionSafeLength( vec3 v ) {
		float maxComponent = max3( abs( v ) );
		return length( v / maxComponent ) * maxComponent;
	}
#endif
struct IncidentLight {
	vec3 color;
	vec3 direction;
	bool visible;
};
struct ReflectedLight {
	vec3 directDiffuse;
	vec3 directSpecular;
	vec3 indirectDiffuse;
	vec3 indirectSpecular;
};
#ifdef USE_ALPHAHASH
	varying vec3 vPosition;
#endif
vec3 transformDirection( in vec3 dir, in mat4 matrix ) {
	return normalize( ( matrix * vec4( dir, 0.0 ) ).xyz );
}
#define inverseTransformDirection transformDirectionByInverseViewMatrix
vec3 transformNormalByInverseViewMatrix( in vec3 normal, in mat4 viewMatrix ) {
	return normalize( ( vec4( normal, 0.0 ) * viewMatrix ).xyz );
}
vec3 transformDirectionByInverseViewMatrix( in vec3 dir, in mat4 viewMatrix ) {
	return normalize( ( vec4( dir, 0.0 ) * viewMatrix ).xyz );
}
bool isPerspectiveMatrix( mat4 m ) {
	return m[ 2 ][ 3 ] == - 1.0;
}
vec2 equirectUv( in vec3 dir ) {
	float u = atan( dir.z, dir.x ) * RECIPROCAL_PI2 + 0.5;
	float v = asin( clamp( dir.y, - 1.0, 1.0 ) ) * RECIPROCAL_PI + 0.5;
	return vec2( u, v );
}
vec3 BRDF_Lambert( const in vec3 diffuseColor ) {
	return RECIPROCAL_PI * diffuseColor;
}
vec3 F_Schlick( const in vec3 f0, const in float f90, const in float dotVH ) {
	float fresnel = exp2( ( - 5.55473 * dotVH - 6.98316 ) * dotVH );
	return f0 * ( 1.0 - fresnel ) + ( f90 * fresnel );
}
float F_Schlick( const in float f0, const in float f90, const in float dotVH ) {
	float fresnel = exp2( ( - 5.55473 * dotVH - 6.98316 ) * dotVH );
	return f0 * ( 1.0 - fresnel ) + ( f90 * fresnel );
} // validated`,pm=`vec3 transformedNormal = objectNormal;
#ifdef USE_TANGENT
	vec3 transformedTangent = objectTangent;
#endif
#ifdef USE_BATCHING
	mat3 bm = mat3( batchingMatrix );
	transformedNormal /= vec3( dot( bm[ 0 ], bm[ 0 ] ), dot( bm[ 1 ], bm[ 1 ] ), dot( bm[ 2 ], bm[ 2 ] ) );
	transformedNormal = bm * transformedNormal;
	#ifdef USE_TANGENT
		transformedTangent = bm * transformedTangent;
	#endif
#endif
#ifdef USE_INSTANCING
	mat3 im = mat3( instanceMatrix );
	transformedNormal /= vec3( dot( im[ 0 ], im[ 0 ] ), dot( im[ 1 ], im[ 1 ] ), dot( im[ 2 ], im[ 2 ] ) );
	transformedNormal = im * transformedNormal;
	#ifdef USE_TANGENT
		transformedTangent = im * transformedTangent;
	#endif
#endif
transformedNormal = normalMatrix * transformedNormal;
#ifdef FLIP_SIDED
	transformedNormal = - transformedNormal;
#endif
#ifdef USE_TANGENT
	transformedTangent = ( modelViewMatrix * vec4( transformedTangent, 0.0 ) ).xyz;
#endif`,mm=`#ifdef USE_DISPLACEMENTMAP
	uniform sampler2D displacementMap;
	uniform float displacementScale;
	uniform float displacementBias;
#endif`,gm=`#ifdef USE_DISPLACEMENTMAP
	transformed += normalize( objectNormal ) * ( texture2D( displacementMap, vDisplacementMapUv ).x * displacementScale + displacementBias );
#endif`,_m=`#ifdef USE_EMISSIVEMAP
	vec4 emissiveColor = texture2D( emissiveMap, vEmissiveMapUv );
	#ifdef DECODE_VIDEO_TEXTURE_EMISSIVE
		emissiveColor = sRGBTransferEOTF( emissiveColor );
	#endif
	totalEmissiveRadiance *= emissiveColor.rgb;
#endif`,xm=`#ifdef USE_EMISSIVEMAP
	uniform sampler2D emissiveMap;
#endif`,vm="gl_FragColor = linearToOutputTexel( gl_FragColor );",ym=`vec4 LinearTransferOETF( in vec4 value ) {
	return value;
}
vec4 sRGBTransferEOTF( in vec4 value ) {
	return vec4( mix( pow( value.rgb * 0.9478672986 + vec3( 0.0521327014 ), vec3( 2.4 ) ), value.rgb * 0.0773993808, vec3( lessThanEqual( value.rgb, vec3( 0.04045 ) ) ) ), value.a );
}
vec4 sRGBTransferOETF( in vec4 value ) {
	return vec4( mix( pow( value.rgb, vec3( 0.41666 ) ) * 1.055 - vec3( 0.055 ), value.rgb * 12.92, vec3( lessThanEqual( value.rgb, vec3( 0.0031308 ) ) ) ), value.a );
}`,bm=`#ifdef USE_ENVMAP
	#ifdef ENV_WORLDPOS
		vec3 cameraToFrag;
		if ( isOrthographic ) {
			cameraToFrag = normalize( vec3( - viewMatrix[ 0 ][ 2 ], - viewMatrix[ 1 ][ 2 ], - viewMatrix[ 2 ][ 2 ] ) );
		} else {
			cameraToFrag = normalize( vWorldPosition - cameraPosition );
		}
		vec3 worldNormal = transformNormalByInverseViewMatrix( normal, viewMatrix );
		#ifdef ENVMAP_MODE_REFLECTION
			vec3 reflectVec = reflect( cameraToFrag, worldNormal );
		#else
			vec3 reflectVec = refract( cameraToFrag, worldNormal, refractionRatio );
		#endif
	#else
		vec3 reflectVec = vReflect;
	#endif
	#ifdef ENVMAP_TYPE_CUBE
		vec4 envColor = textureCube( envMap, envMapRotation * reflectVec );
		#ifdef ENVMAP_BLENDING_MULTIPLY
			outgoingLight = mix( outgoingLight, outgoingLight * envColor.xyz, specularStrength * reflectivity );
		#elif defined( ENVMAP_BLENDING_MIX )
			outgoingLight = mix( outgoingLight, envColor.xyz, specularStrength * reflectivity );
		#elif defined( ENVMAP_BLENDING_ADD )
			outgoingLight += envColor.xyz * specularStrength * reflectivity;
		#endif
	#endif
#endif`,Sm=`#ifdef USE_ENVMAP
	uniform float envMapIntensity;
	uniform mat3 envMapRotation;
	uniform samplerCube envMap;
	#ifdef ENVMAP_TYPE_PMREM
		float roughnessToMip( const in float roughness ) {
			float r = clamp( roughness, 0.0, 1.0 );
			return ENVMAP_MAX_LOD * r * ( 2.0 - r );
		}
	#endif
#endif`,Mm=`#ifdef USE_ENVMAP
	uniform float reflectivity;
	#if defined( USE_BUMPMAP ) || defined( USE_NORMALMAP ) || defined( PHONG ) || defined( LAMBERT )
		#define ENV_WORLDPOS
	#endif
	#ifdef ENV_WORLDPOS
		varying vec3 vWorldPosition;
		uniform float refractionRatio;
	#else
		varying vec3 vReflect;
	#endif
#endif`,wm=`#ifdef USE_ENVMAP
	#if defined( USE_BUMPMAP ) || defined( USE_NORMALMAP ) || defined( PHONG ) || defined( LAMBERT )
		#define ENV_WORLDPOS
	#endif
	#ifdef ENV_WORLDPOS
		
		varying vec3 vWorldPosition;
	#else
		varying vec3 vReflect;
		uniform float refractionRatio;
	#endif
#endif`,Em=`#ifdef USE_ENVMAP
	#ifdef ENV_WORLDPOS
		vWorldPosition = worldPosition.xyz;
	#else
		vec3 cameraToVertex;
		if ( isOrthographic ) {
			cameraToVertex = normalize( vec3( - viewMatrix[ 0 ][ 2 ], - viewMatrix[ 1 ][ 2 ], - viewMatrix[ 2 ][ 2 ] ) );
		} else {
			cameraToVertex = normalize( worldPosition.xyz - cameraPosition );
		}
		vec3 worldNormal = transformNormalByInverseViewMatrix( transformedNormal, viewMatrix );
		#ifdef ENVMAP_MODE_REFLECTION
			vReflect = reflect( cameraToVertex, worldNormal );
		#else
			vReflect = refract( cameraToVertex, worldNormal, refractionRatio );
		#endif
	#endif
#endif`,Am=`#ifdef USE_FOG
	vFogDepth = - mvPosition.z;
#endif`,Tm=`#ifdef USE_FOG
	varying float vFogDepth;
#endif`,Cm=`#ifdef USE_FOG
	#ifdef FOG_EXP2
		float fogFactor = 1.0 - exp( - fogDensity * fogDensity * vFogDepth * vFogDepth );
	#else
		float fogFactor = smoothstep( fogNear, fogFar, vFogDepth );
	#endif
	gl_FragColor.rgb = mix( gl_FragColor.rgb, fogColor, fogFactor );
#endif`,Rm=`#ifdef USE_FOG
	uniform vec3 fogColor;
	varying float vFogDepth;
	#ifdef FOG_EXP2
		uniform float fogDensity;
	#else
		uniform float fogNear;
		uniform float fogFar;
	#endif
#endif`,Pm=`#ifdef USE_GRADIENTMAP
	uniform sampler2D gradientMap;
#endif
vec3 getGradientIrradiance( vec3 normal, vec3 lightDirection ) {
	float dotNL = dot( normal, lightDirection );
	vec2 coord = vec2( dotNL * 0.5 + 0.5, 0.0 );
	#ifdef USE_GRADIENTMAP
		return vec3( texture2D( gradientMap, coord ).r );
	#else
		vec2 fw = fwidth( coord ) * 0.5;
		return mix( vec3( 0.7 ), vec3( 1.0 ), smoothstep( 0.7 - fw.x, 0.7 + fw.x, coord.x ) );
	#endif
}`,Im=`#ifdef USE_LIGHTMAP
	uniform sampler2D lightMap;
	uniform float lightMapIntensity;
#endif`,Lm=`LambertMaterial material;
material.diffuseColor = diffuseColor.rgb;
material.specularStrength = specularStrength;`,Dm=`varying vec3 vViewPosition;
struct LambertMaterial {
	vec3 diffuseColor;
	float specularStrength;
};
void RE_Direct_Lambert( const in IncidentLight directLight, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in LambertMaterial material, inout ReflectedLight reflectedLight ) {
	float dotNL = saturate( dot( geometryNormal, directLight.direction ) );
	vec3 irradiance = dotNL * directLight.color;
	reflectedLight.directDiffuse += irradiance * BRDF_Lambert( material.diffuseColor );
}
void RE_IndirectDiffuse_Lambert( const in vec3 irradiance, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in LambertMaterial material, inout ReflectedLight reflectedLight ) {
	reflectedLight.indirectDiffuse += irradiance * BRDF_Lambert( material.diffuseColor );
}
#define RE_Direct				RE_Direct_Lambert
#define RE_IndirectDiffuse		RE_IndirectDiffuse_Lambert`,Nm=`uniform bool receiveShadow;
uniform vec3 ambientLightColor;
#if defined( USE_LIGHT_PROBES )
	uniform vec3 lightProbe[ 9 ];
#endif
vec3 shGetIrradianceAt( in vec3 normal, in vec3 shCoefficients[ 9 ] ) {
	float x = normal.x, y = normal.y, z = normal.z;
	vec3 result = shCoefficients[ 0 ] * 0.886227;
	result += shCoefficients[ 1 ] * 2.0 * 0.511664 * y;
	result += shCoefficients[ 2 ] * 2.0 * 0.511664 * z;
	result += shCoefficients[ 3 ] * 2.0 * 0.511664 * x;
	result += shCoefficients[ 4 ] * 2.0 * 0.429043 * x * y;
	result += shCoefficients[ 5 ] * 2.0 * 0.429043 * y * z;
	result += shCoefficients[ 6 ] * ( 0.743125 * z * z - 0.247708 );
	result += shCoefficients[ 7 ] * 2.0 * 0.429043 * x * z;
	result += shCoefficients[ 8 ] * 0.429043 * ( x * x - y * y );
	return result;
}
vec3 getLightProbeIrradiance( const in vec3 lightProbe[ 9 ], const in vec3 normal ) {
	vec3 worldNormal = transformNormalByInverseViewMatrix( normal, viewMatrix );
	vec3 irradiance = shGetIrradianceAt( worldNormal, lightProbe );
	return irradiance;
}
vec3 getAmbientLightIrradiance( const in vec3 ambientLightColor ) {
	vec3 irradiance = ambientLightColor;
	return irradiance;
}
float getDistanceAttenuation( const in float lightDistance, const in float cutoffDistance, const in float decayExponent ) {
	float distanceFalloff = 1.0 / max( pow( lightDistance, decayExponent ), 0.01 );
	if ( cutoffDistance > 0.0 ) {
		distanceFalloff *= pow2( saturate( 1.0 - pow4( lightDistance / cutoffDistance ) ) );
	}
	return distanceFalloff;
}
float getSpotAttenuation( const in float coneCosine, const in float penumbraCosine, const in float angleCosine ) {
	return smoothstep( coneCosine, penumbraCosine, angleCosine );
}
#if NUM_SUN_LIGHTS > 0
	struct SunLight {
		vec3 direction;
		vec3 color;
	};
	uniform SunLight sunLights[ NUM_SUN_LIGHTS ];
	void getSunLightInfo( const in SunLight sunLight, out IncidentLight light ) {
		light.color = sunLight.color;
		light.direction = sunLight.direction;
		light.visible = true;
	}
#endif
#if NUM_DIR_LIGHTS > 0
	struct DirectionalLight {
		vec3 direction;
		vec3 color;
	};
	uniform DirectionalLight directionalLights[ NUM_DIR_LIGHTS ];
	void getDirectionalLightInfo( const in DirectionalLight directionalLight, out IncidentLight light ) {
		light.color = directionalLight.color;
		light.direction = directionalLight.direction;
		light.visible = true;
	}
#endif
#if NUM_POINT_LIGHTS > 0
	struct PointLight {
		vec3 position;
		vec3 color;
		float distance;
		float decay;
	};
	uniform PointLight pointLights[ NUM_POINT_LIGHTS ];
	void getPointLightInfo( const in PointLight pointLight, const in vec3 geometryPosition, out IncidentLight light ) {
		vec3 lVector = pointLight.position - geometryPosition;
		light.direction = normalize( lVector );
		float lightDistance = length( lVector );
		light.color = pointLight.color;
		light.color *= getDistanceAttenuation( lightDistance, pointLight.distance, pointLight.decay );
		light.visible = ( light.color != vec3( 0.0 ) );
	}
#endif
#if NUM_SPOT_LIGHTS > 0
	struct SpotLight {
		vec3 position;
		vec3 direction;
		vec3 color;
		float distance;
		float decay;
		float coneCos;
		float penumbraCos;
	};
	uniform SpotLight spotLights[ NUM_SPOT_LIGHTS ];
	void getSpotLightInfo( const in SpotLight spotLight, const in vec3 geometryPosition, out IncidentLight light ) {
		vec3 lVector = spotLight.position - geometryPosition;
		light.direction = normalize( lVector );
		float angleCos = dot( light.direction, spotLight.direction );
		float spotAttenuation = getSpotAttenuation( spotLight.coneCos, spotLight.penumbraCos, angleCos );
		if ( spotAttenuation > 0.0 ) {
			float lightDistance = length( lVector );
			light.color = spotLight.color * spotAttenuation;
			light.color *= getDistanceAttenuation( lightDistance, spotLight.distance, spotLight.decay );
			light.visible = ( light.color != vec3( 0.0 ) );
		} else {
			light.color = vec3( 0.0 );
			light.visible = false;
		}
	}
#endif
#if NUM_RECT_AREA_LIGHTS > 0
	struct RectAreaLight {
		vec3 color;
		vec3 position;
		vec3 halfWidth;
		vec3 halfHeight;
	};
	uniform sampler2D ltc_1;	uniform sampler2D ltc_2;
	uniform RectAreaLight rectAreaLights[ NUM_RECT_AREA_LIGHTS ];
#endif
#if NUM_HEMI_LIGHTS > 0
	struct HemisphereLight {
		vec3 direction;
		vec3 skyColor;
		vec3 groundColor;
	};
	uniform HemisphereLight hemisphereLights[ NUM_HEMI_LIGHTS ];
	vec3 getHemisphereLightIrradiance( const in HemisphereLight hemiLight, const in vec3 normal ) {
		float dotNL = dot( normal, hemiLight.direction );
		float hemiDiffuseWeight = 0.5 * dotNL + 0.5;
		vec3 irradiance = mix( hemiLight.groundColor, hemiLight.skyColor, hemiDiffuseWeight );
		return irradiance;
	}
#endif
#include <lightprobes_pars_fragment>`,Um=`#ifdef USE_ENVMAP
	vec3 getIBLIrradiance( const in vec3 normal ) {
		#ifdef ENVMAP_TYPE_PMREM
			vec3 worldNormal = transformNormalByInverseViewMatrix( normal, viewMatrix );
			vec4 envMapColor = textureLod( envMap, envMapRotation * worldNormal, ENVMAP_MAX_LOD );
			return PI * envMapColor.rgb * envMapIntensity;
		#else
			return vec3( 0.0 );
		#endif
	}
	vec3 getIBLRadiance( const in vec3 viewDir, const in vec3 normal, const in float roughness ) {
		#ifdef ENVMAP_TYPE_PMREM
			vec3 reflectVec = reflect( - viewDir, normal );
			reflectVec = normalize( mix( reflectVec, normal, pow4( roughness ) ) );
			reflectVec = transformDirectionByInverseViewMatrix( reflectVec, viewMatrix );
			vec4 envMapColor = textureLod( envMap, envMapRotation * reflectVec, roughnessToMip( roughness ) );
			return envMapColor.rgb * envMapIntensity;
		#else
			return vec3( 0.0 );
		#endif
	}
	#ifdef USE_RETROREFLECTION
		vec3 getIBLRetroRadiance( const in vec3 viewDir, const in vec3 normal, const in float roughness ) {
			#ifdef ENVMAP_TYPE_PMREM
				vec3 retroVec = normalize( mix( viewDir, normal, pow4( roughness ) ) );
				retroVec = transformDirectionByInverseViewMatrix( retroVec, viewMatrix );
				vec4 envMapColor = textureLod( envMap, envMapRotation * retroVec, roughnessToMip( roughness ) );
				return envMapColor.rgb * envMapIntensity;
			#else
				return vec3( 0.0 );
			#endif
		}
	#endif
	#ifdef USE_ANISOTROPY
		vec3 getIBLAnisotropyRadiance( const in vec3 viewDir, const in vec3 normal, const in float roughness, const in vec3 bitangent, const in float anisotropy ) {
			#ifdef ENVMAP_TYPE_PMREM
				vec3 bentNormal = cross( bitangent, viewDir );
				bentNormal = normalize( cross( bentNormal, bitangent ) );
				bentNormal = normalize( mix( bentNormal, normal, pow2( pow2( 1.0 - anisotropy * ( 1.0 - roughness ) ) ) ) );
				return getIBLRadiance( viewDir, bentNormal, roughness );
			#else
				return vec3( 0.0 );
			#endif
		}
		#ifdef USE_RETROREFLECTION
			vec3 getIBLAnisotropyRetroRadiance( const in vec3 viewDir, const in vec3 normal, const in float roughness, const in vec3 bitangent, const in float anisotropy ) {
				#ifdef ENVMAP_TYPE_PMREM
					vec3 bentNormal = cross( bitangent, viewDir );
					bentNormal = normalize( cross( bentNormal, bitangent ) );
					bentNormal = normalize( mix( bentNormal, normal, pow2( pow2( 1.0 - anisotropy * ( 1.0 - roughness ) ) ) ) );
					return getIBLRetroRadiance( viewDir, bentNormal, roughness );
				#else
					return vec3( 0.0 );
				#endif
			}
		#endif
	#endif
#endif`,Fm=`ToonMaterial material;
material.diffuseColor = diffuseColor.rgb;`,Om=`varying vec3 vViewPosition;
struct ToonMaterial {
	vec3 diffuseColor;
};
void RE_Direct_Toon( const in IncidentLight directLight, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in ToonMaterial material, inout ReflectedLight reflectedLight ) {
	vec3 irradiance = getGradientIrradiance( geometryNormal, directLight.direction ) * directLight.color;
	reflectedLight.directDiffuse += irradiance * BRDF_Lambert( material.diffuseColor );
}
void RE_IndirectDiffuse_Toon( const in vec3 irradiance, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in ToonMaterial material, inout ReflectedLight reflectedLight ) {
	reflectedLight.indirectDiffuse += irradiance * BRDF_Lambert( material.diffuseColor );
}
#define RE_Direct				RE_Direct_Toon
#define RE_IndirectDiffuse		RE_IndirectDiffuse_Toon`,Bm=`BlinnPhongMaterial material;
material.diffuseColor = diffuseColor.rgb;
material.specularColor = specular;
material.specularShininess = shininess;
material.specularStrength = specularStrength;`,km=`varying vec3 vViewPosition;
struct BlinnPhongMaterial {
	vec3 diffuseColor;
	vec3 specularColor;
	float specularShininess;
	float specularStrength;
};
void RE_Direct_BlinnPhong( const in IncidentLight directLight, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in BlinnPhongMaterial material, inout ReflectedLight reflectedLight ) {
	float dotNL = saturate( dot( geometryNormal, directLight.direction ) );
	vec3 irradiance = dotNL * directLight.color;
	reflectedLight.directDiffuse += irradiance * BRDF_Lambert( material.diffuseColor );
	reflectedLight.directSpecular += irradiance * BRDF_BlinnPhong( directLight.direction, geometryViewDir, geometryNormal, material.specularColor, material.specularShininess ) * material.specularStrength;
}
void RE_IndirectDiffuse_BlinnPhong( const in vec3 irradiance, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in BlinnPhongMaterial material, inout ReflectedLight reflectedLight ) {
	reflectedLight.indirectDiffuse += irradiance * BRDF_Lambert( material.diffuseColor );
}
#define RE_Direct				RE_Direct_BlinnPhong
#define RE_IndirectDiffuse		RE_IndirectDiffuse_BlinnPhong`,zm=`PhysicalMaterial material;
material.diffuseColor = diffuseColor.rgb;
material.diffuseContribution = diffuseColor.rgb * ( 1.0 - metalnessFactor );
material.metalness = metalnessFactor;
vec3 dxy = max( abs( dFdx( nonPerturbedNormal ) ), abs( dFdy( nonPerturbedNormal ) ) );
float geometryRoughness = max( max( dxy.x, dxy.y ), dxy.z );
material.roughness = max( roughnessFactor, 0.045 );
material.roughness += geometryRoughness;
material.roughness = min( material.roughness, 1.0 );
#ifdef USE_DIFFUSE_ROUGHNESS
	float diffuseRoughnessFactor = diffuseRoughness;
	#ifdef USE_DIFFUSE_ROUGHNESSMAP
		diffuseRoughnessFactor *= texture2D( diffuseRoughnessMap, vDiffuseRoughnessMapUv ).r;
	#endif
	material.diffuseRoughness = saturate( diffuseRoughnessFactor );
#endif
#ifdef IOR
	material.ior = ior;
	#ifdef USE_SPECULAR
		float specularIntensityFactor = specularIntensity;
		vec3 specularColorFactor = specularColor;
		#ifdef USE_SPECULAR_COLORMAP
			specularColorFactor *= texture2D( specularColorMap, vSpecularColorMapUv ).rgb;
		#endif
		#ifdef USE_SPECULAR_INTENSITYMAP
			specularIntensityFactor *= texture2D( specularIntensityMap, vSpecularIntensityMapUv ).a;
		#endif
		material.specularF90 = mix( specularIntensityFactor, 1.0, metalnessFactor );
	#else
		float specularIntensityFactor = 1.0;
		vec3 specularColorFactor = vec3( 1.0 );
		material.specularF90 = 1.0;
	#endif
	material.specularColor = min( pow2( ( material.ior - 1.0 ) / ( material.ior + 1.0 ) ) * specularColorFactor, vec3( 1.0 ) ) * specularIntensityFactor;
	material.specularColorBlended = mix( material.specularColor, diffuseColor.rgb, metalnessFactor );
#else
	material.specularColor = vec3( 0.04 );
	material.specularColorBlended = mix( material.specularColor, diffuseColor.rgb, metalnessFactor );
	material.specularF90 = 1.0;
#endif
#ifdef USE_CLEARCOAT
	material.clearcoat = clearcoat;
	material.clearcoatRoughness = clearcoatRoughness;
	material.clearcoatF0 = vec3( 0.04 );
	material.clearcoatF90 = 1.0;
	#ifdef USE_CLEARCOATMAP
		material.clearcoat *= texture2D( clearcoatMap, vClearcoatMapUv ).x;
	#endif
	#ifdef USE_CLEARCOAT_ROUGHNESSMAP
		material.clearcoatRoughness *= texture2D( clearcoatRoughnessMap, vClearcoatRoughnessMapUv ).y;
	#endif
	material.clearcoat = saturate( material.clearcoat );	material.clearcoatRoughness = max( material.clearcoatRoughness, 0.045 );
	material.clearcoatRoughness += geometryRoughness;
	material.clearcoatRoughness = min( material.clearcoatRoughness, 1.0 );
#endif
#ifdef USE_DISPERSION
	material.dispersion = dispersion;
#endif
#ifdef USE_RETROREFLECTION
	material.retroreflectivity = retroreflectivity;
#endif
#ifdef USE_IRIDESCENCE
	material.iridescence = iridescence;
	material.iridescenceIOR = iridescenceIOR;
	#ifdef USE_IRIDESCENCEMAP
		material.iridescence *= texture2D( iridescenceMap, vIridescenceMapUv ).r;
	#endif
	#ifdef USE_IRIDESCENCE_THICKNESSMAP
		material.iridescenceThickness = (iridescenceThicknessMaximum - iridescenceThicknessMinimum) * texture2D( iridescenceThicknessMap, vIridescenceThicknessMapUv ).g + iridescenceThicknessMinimum;
	#else
		material.iridescenceThickness = iridescenceThicknessMaximum;
	#endif
#endif
#ifdef USE_SHEEN
	material.sheenColor = sheenColor;
	#ifdef USE_SHEEN_COLORMAP
		material.sheenColor *= texture2D( sheenColorMap, vSheenColorMapUv ).rgb;
	#endif
	material.sheenRoughness = clamp( sheenRoughness, 0.0001, 1.0 );
	#ifdef USE_SHEEN_ROUGHNESSMAP
		material.sheenRoughness *= texture2D( sheenRoughnessMap, vSheenRoughnessMapUv ).a;
	#endif
#endif
#ifdef USE_ANISOTROPY
	#ifdef USE_ANISOTROPYMAP
		mat2 anisotropyMat = mat2( anisotropyVector.x, anisotropyVector.y, - anisotropyVector.y, anisotropyVector.x );
		vec3 anisotropyPolar = texture2D( anisotropyMap, vAnisotropyMapUv ).rgb;
		vec2 anisotropyV = anisotropyMat * normalize( 2.0 * anisotropyPolar.rg - vec2( 1.0 ) ) * anisotropyPolar.b;
	#else
		vec2 anisotropyV = anisotropyVector;
	#endif
	material.anisotropy = length( anisotropyV );
	if( material.anisotropy == 0.0 ) {
		anisotropyV = vec2( 1.0, 0.0 );
	} else {
		anisotropyV /= material.anisotropy;
		material.anisotropy = saturate( material.anisotropy );
	}
	material.alphaT = mix( pow2( material.roughness ), 1.0, pow2( material.anisotropy ) );
	material.anisotropyT = tbn[ 0 ] * anisotropyV.x + tbn[ 1 ] * anisotropyV.y;
	material.anisotropyB = tbn[ 1 ] * anisotropyV.x - tbn[ 0 ] * anisotropyV.y;
#endif`,Vm=`uniform sampler2D dfgLUT;
struct PhysicalMaterial {
	vec3 diffuseColor;
	vec3 diffuseContribution;
	vec3 specularColor;
	vec3 specularColorBlended;
	float roughness;
	float metalness;
	float specularF90;
	float dispersion;
	vec2 dfg;
	vec3 multiScatteringCompensation;
	#ifdef USE_DIFFUSE_ROUGHNESS
		float diffuseRoughness;
	#endif
	#ifdef USE_RETROREFLECTION
		float retroreflectivity;
	#endif
	#ifdef USE_CLEARCOAT
		float clearcoat;
		float clearcoatRoughness;
		vec3 clearcoatF0;
		float clearcoatF90;
	#endif
	#ifdef USE_IRIDESCENCE
		float iridescence;
		float iridescenceIOR;
		float iridescenceThickness;
		vec3 iridescenceFresnel;
		vec3 iridescenceF0Dielectric;
		vec3 iridescenceF0Metallic;
	#endif
	#ifdef USE_SHEEN
		vec3 sheenColor;
		float sheenRoughness;
	#endif
	#ifdef IOR
		float ior;
	#endif
	#ifdef USE_TRANSMISSION
		float transmission;
		float transmissionAlpha;
		float thickness;
		float attenuationDistance;
		vec3 attenuationColor;
	#endif
	#ifdef USE_ANISOTROPY
		float anisotropy;
		float alphaT;
		vec3 anisotropyT;
		vec3 anisotropyB;
	#endif
};
vec3 clearcoatSpecularDirect = vec3( 0.0 );
vec3 clearcoatSpecularIndirect = vec3( 0.0 );
vec3 sheenSpecularDirect = vec3( 0.0 );
vec3 sheenSpecularIndirect = vec3(0.0 );
vec3 Schlick_to_F0( const in vec3 f, const in float f90, const in float dotVH ) {
    float x = clamp( 1.0 - dotVH, 0.0, 1.0 );
    float x2 = x * x;
    float x5 = clamp( x * x2 * x2, 0.0, 0.9999 );
    return ( f - vec3( f90 ) * x5 ) / ( 1.0 - x5 );
}
#ifdef USE_DIFFUSE_ROUGHNESS
	const float EON_EPSILON = 1e-7;
	float FON_DirectionalAlbedo( const in float mu, const in float roughness, const in float A ) {
		float muComp = 1.0 - mu;
		float gOverPi = muComp * ( 0.0571085289 + muComp * ( 0.491881867 + muComp * ( - 0.332181442 + muComp * 0.0714429953 ) ) );
		return A * ( 1.0 + roughness * gOverPi );
	}
	vec3 BRDF_EON( const in vec3 lightDir, const in vec3 viewDir, const in vec3 normal, const in vec3 diffuseColor, const in float roughness ) {
		vec3 rho = saturate( diffuseColor );
		if ( roughness <= EON_EPSILON ) return BRDF_Lambert( rho );
		float dotNL = saturate( dot( normal, lightDir ) );
		float dotNV = saturate( dot( normal, viewDir ) );
		float s = dot( lightDir, viewDir ) - dotNL * dotNV;
		float sOverT = ( s > 0.0 ) ? s / max( max( dotNL, dotNV ), EON_EPSILON ) : s;
		float A = 1.0 / ( 1.0 + ( 0.5 - 2.0 / ( 3.0 * PI ) ) * roughness );
		vec3 singleScatter = rho * RECIPROCAL_PI * A * ( 1.0 + roughness * sOverT );
		float averageAlbedo = A * ( 1.0 + ( 2.0 / 3.0 - 28.0 / ( 15.0 * PI ) ) * roughness );
		float albedoV = FON_DirectionalAlbedo( dotNV, roughness, A );
		float albedoL = FON_DirectionalAlbedo( dotNL, roughness, A );
		vec3 rhoMultiScatter = rho * rho * averageAlbedo / max( vec3( EON_EPSILON ), vec3( 1.0 ) - rho * ( 1.0 - averageAlbedo ) );
		vec3 multiScatter = rhoMultiScatter * RECIPROCAL_PI
			* max( EON_EPSILON, 1.0 - albedoV )
			* max( EON_EPSILON, 1.0 - albedoL )
			/ max( EON_EPSILON, 1.0 - averageAlbedo );
		return singleScatter + multiScatter;
	}
	vec3 EON_DirectionalAlbedo( const in vec3 diffuseColor, const in float roughness, const in float dotNV ) {
		vec3 rho = saturate( diffuseColor );
		if ( roughness <= EON_EPSILON ) return rho;
		float A = 1.0 / ( 1.0 + ( 0.5 - 2.0 / ( 3.0 * PI ) ) * roughness );
		float directionalAlbedo = FON_DirectionalAlbedo( dotNV, roughness, A );
		float averageAlbedo = A * ( 1.0 + ( 2.0 / 3.0 - 28.0 / ( 15.0 * PI ) ) * roughness );
		vec3 rhoMultiScatter = rho * rho * averageAlbedo / max( vec3( EON_EPSILON ), vec3( 1.0 ) - rho * ( 1.0 - averageAlbedo ) );
		return rho * directionalAlbedo + rhoMultiScatter * ( 1.0 - directionalAlbedo );
	}
#endif
float V_GGX_SmithCorrelated( const in float alpha, const in float dotNL, const in float dotNV ) {
	float a2 = pow2( alpha );
	float gv = dotNL * sqrt( a2 + ( 1.0 - a2 ) * pow2( dotNV ) );
	float gl = dotNV * sqrt( a2 + ( 1.0 - a2 ) * pow2( dotNL ) );
	return 0.5 / max( gv + gl, EPSILON );
}
float D_GGX( const in float alpha, const in float dotNH ) {
	float a2 = pow2( alpha );
	float denom = pow2( dotNH ) * ( a2 - 1.0 ) + 1.0;
	return RECIPROCAL_PI * a2 / pow2( denom );
}
#ifdef USE_ANISOTROPY
	float V_GGX_SmithCorrelated_Anisotropic( const in float alphaT, const in float alphaB, const in float dotTV, const in float dotBV, const in float dotTL, const in float dotBL, const in float dotNV, const in float dotNL ) {
		float gv = dotNL * length( vec3( alphaT * dotTV, alphaB * dotBV, dotNV ) );
		float gl = dotNV * length( vec3( alphaT * dotTL, alphaB * dotBL, dotNL ) );
		return 0.5 / max( gv + gl, EPSILON );
	}
	float D_GGX_Anisotropic( const in float alphaT, const in float alphaB, const in float dotNH, const in float dotTH, const in float dotBH ) {
		float a2 = alphaT * alphaB;
		highp vec3 v = vec3( alphaB * dotTH, alphaT * dotBH, a2 * dotNH );
		highp float v2 = dot( v, v );
		float w2 = a2 / v2;
		return RECIPROCAL_PI * a2 * pow2 ( w2 );
	}
#endif
#ifdef USE_CLEARCOAT
	vec3 BRDF_GGX_Clearcoat( const in vec3 lightDir, const in vec3 viewDir, const in vec3 normal, const in PhysicalMaterial material) {
		vec3 f0 = material.clearcoatF0;
		float f90 = material.clearcoatF90;
		float roughness = max( material.clearcoatRoughness, 0.045 );
		float alpha = pow2( roughness );
		vec3 halfDir = normalize( lightDir + viewDir );
		float dotNL = saturate( dot( normal, lightDir ) );
		float dotNV = saturate( dot( normal, viewDir ) );
		float dotNH = saturate( dot( normal, halfDir ) );
		float dotVH = saturate( dot( viewDir, halfDir ) );
		vec3 F = F_Schlick( f0, f90, dotVH );
		float V = V_GGX_SmithCorrelated( alpha, dotNL, dotNV );
		float D = D_GGX( alpha, dotNH );
		return F * ( V * D );
	}
#endif
vec3 BRDF_GGX( const in vec3 lightDir, const in vec3 viewDir, const in vec3 normal, const in PhysicalMaterial material ) {
	vec3 f0 = material.specularColorBlended;
	float f90 = material.specularF90;
	float roughness = max( material.roughness, 0.045 );
	float alpha = pow2( roughness );
	vec3 halfDir = normalize( lightDir + viewDir );
	float dotNL = saturate( dot( normal, lightDir ) );
	float dotNV = saturate( dot( normal, viewDir ) );
	float dotNH = saturate( dot( normal, halfDir ) );
	float dotVH = saturate( dot( viewDir, halfDir ) );
	vec3 F = F_Schlick( f0, f90, dotVH );
	#ifdef USE_IRIDESCENCE
		F = mix( F, material.iridescenceFresnel, material.iridescence );
	#endif
	#ifdef USE_ANISOTROPY
		float dotTL = dot( material.anisotropyT, lightDir );
		float dotTV = dot( material.anisotropyT, viewDir );
		float dotTH = dot( material.anisotropyT, halfDir );
		float dotBL = dot( material.anisotropyB, lightDir );
		float dotBV = dot( material.anisotropyB, viewDir );
		float dotBH = dot( material.anisotropyB, halfDir );
		float alphaT = max( material.alphaT, alpha );
		float V = V_GGX_SmithCorrelated_Anisotropic( alphaT, alpha, dotTV, dotBV, dotTL, dotBL, dotNV, dotNL );
		float D = D_GGX_Anisotropic( alphaT, alpha, dotNH, dotTH, dotBH );
	#else
		float V = V_GGX_SmithCorrelated( alpha, dotNL, dotNV );
		float D = D_GGX( alpha, dotNH );
	#endif
	return F * ( V * D );
}
vec2 LTC_Uv( const in vec3 N, const in vec3 V, const in float roughness ) {
	const float LUT_SIZE = 64.0;
	const float LUT_SCALE = ( LUT_SIZE - 1.0 ) / LUT_SIZE;
	const float LUT_BIAS = 0.5 / LUT_SIZE;
	float dotNV = saturate( dot( N, V ) );
	vec2 uv = vec2( roughness, sqrt( 1.0 - dotNV ) );
	uv = uv * LUT_SCALE + LUT_BIAS;
	return uv;
}
float LTC_ClippedSphereFormFactor( const in vec3 f ) {
	float l = length( f );
	return max( ( l * l + f.z ) / ( l + 1.0 ), 0.0 );
}
vec3 LTC_EdgeVectorFormFactor( const in vec3 v1, const in vec3 v2 ) {
	float x = dot( v1, v2 );
	float y = abs( x );
	float a = 0.8543985 + ( 0.4965155 + 0.0145206 * y ) * y;
	float b = 3.4175940 + ( 4.1616724 + y ) * y;
	float v = a / b;
	float theta_sintheta = ( x > 0.0 ) ? v : 0.5 * inversesqrt( max( 1.0 - x * x, 1e-7 ) ) - v;
	return cross( v1, v2 ) * theta_sintheta;
}
vec3 LTC_Evaluate( const in vec3 N, const in vec3 V, const in vec3 P, const in mat3 mInv, const in vec3 rectCoords[ 4 ] ) {
	vec3 v1 = rectCoords[ 1 ] - rectCoords[ 0 ];
	vec3 v2 = rectCoords[ 3 ] - rectCoords[ 0 ];
	vec3 lightNormal = cross( v1, v2 );
	if( dot( lightNormal, P - rectCoords[ 0 ] ) < 0.0 ) return vec3( 0.0 );
	vec3 T1, T2;
	T1 = normalize( V - N * dot( V, N ) );
	T2 = - cross( N, T1 );
	mat3 mat = mInv * transpose( mat3( T1, T2, N ) );
	vec3 coords[ 4 ];
	coords[ 0 ] = mat * ( rectCoords[ 0 ] - P );
	coords[ 1 ] = mat * ( rectCoords[ 1 ] - P );
	coords[ 2 ] = mat * ( rectCoords[ 2 ] - P );
	coords[ 3 ] = mat * ( rectCoords[ 3 ] - P );
	coords[ 0 ] = normalize( coords[ 0 ] );
	coords[ 1 ] = normalize( coords[ 1 ] );
	coords[ 2 ] = normalize( coords[ 2 ] );
	coords[ 3 ] = normalize( coords[ 3 ] );
	vec3 vectorFormFactor = vec3( 0.0 );
	vectorFormFactor += LTC_EdgeVectorFormFactor( coords[ 0 ], coords[ 1 ] );
	vectorFormFactor += LTC_EdgeVectorFormFactor( coords[ 1 ], coords[ 2 ] );
	vectorFormFactor += LTC_EdgeVectorFormFactor( coords[ 2 ], coords[ 3 ] );
	vectorFormFactor += LTC_EdgeVectorFormFactor( coords[ 3 ], coords[ 0 ] );
	float result = LTC_ClippedSphereFormFactor( vectorFormFactor );
	return vec3( result );
}
#if defined( USE_SHEEN )
float D_Charlie( float roughness, float dotNH ) {
	float alpha = pow2( roughness );
	float invAlpha = 1.0 / alpha;
	float cos2h = dotNH * dotNH;
	float sin2h = max( 1.0 - cos2h, 0.0078125 );
	return ( 2.0 + invAlpha ) * pow( sin2h, invAlpha * 0.5 ) / ( 2.0 * PI );
}
float V_Neubelt( float dotNV, float dotNL ) {
	return saturate( 1.0 / ( 4.0 * ( dotNL + dotNV - dotNL * dotNV ) ) );
}
vec3 BRDF_Sheen( const in vec3 lightDir, const in vec3 viewDir, const in vec3 normal, vec3 sheenColor, const in float sheenRoughness ) {
	vec3 halfDir = normalize( lightDir + viewDir );
	float dotNL = saturate( dot( normal, lightDir ) );
	float dotNV = saturate( dot( normal, viewDir ) );
	float dotNH = saturate( dot( normal, halfDir ) );
	float D = D_Charlie( sheenRoughness, dotNH );
	float V = V_Neubelt( dotNV, dotNL );
	return sheenColor * ( D * V );
}
#endif
float IBLSheenBRDF( const in vec3 normal, const in vec3 viewDir, const in float roughness ) {
	float dotNV = saturate( dot( normal, viewDir ) );
	float r2 = roughness * roughness;
	float rInv = 1.0 / ( roughness + 0.1 );
	float a = -1.9362 + 1.0678 * roughness + 0.4573 * r2 - 0.8469 * rInv;
	float b = -0.6014 + 0.5538 * roughness - 0.4670 * r2 - 0.1255 * rInv;
	float DG = exp( a * dotNV + b );
	return saturate( DG );
}
vec3 EnvironmentBRDF( const in vec3 normal, const in vec3 viewDir, const in vec3 specularColor, const in float specularF90, const in float roughness ) {
	float dotNV = saturate( dot( normal, viewDir ) );
	vec2 fab = texture2D( dfgLUT, vec2( roughness, dotNV ) ).rg;
	return specularColor * fab.x + specularF90 * fab.y;
}
#ifdef USE_IRIDESCENCE
void computeMultiscatteringIridescence( const in vec2 fab, const in vec3 specularColor, const in float specularF90, const in float iridescence, const in vec3 iridescenceF0, inout vec3 singleScatter, inout vec3 multiScatter ) {
#else
void computeMultiscattering( const in vec2 fab, const in vec3 specularColor, const in float specularF90, inout vec3 singleScatter, inout vec3 multiScatter ) {
#endif
	#ifdef USE_IRIDESCENCE
		vec3 Fr = mix( specularColor, iridescenceF0, iridescence );
	#else
		vec3 Fr = specularColor;
	#endif
	vec3 FssEss = Fr * fab.x + specularF90 * fab.y;
	float Ess = fab.x + fab.y;
	float Ems = 1.0 - Ess;
	vec3 Favg = Fr + ( 1.0 - Fr ) * 0.047619;	vec3 Fms = FssEss * Favg / ( 1.0 - Ems * Favg );
	singleScatter += FssEss;
	multiScatter += Fms * Ems;
}
#if NUM_RECT_AREA_LIGHTS > 0
	void RE_Direct_RectArea_Physical( const in RectAreaLight rectAreaLight, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in PhysicalMaterial material, inout ReflectedLight reflectedLight ) {
		vec3 normal = geometryNormal;
		vec3 viewDir = geometryViewDir;
		vec3 position = geometryPosition;
		vec3 lightPos = rectAreaLight.position;
		vec3 halfWidth = rectAreaLight.halfWidth;
		vec3 halfHeight = rectAreaLight.halfHeight;
		vec3 lightColor = rectAreaLight.color;
		float roughness = material.roughness;
		vec3 rectCoords[ 4 ];
		rectCoords[ 0 ] = lightPos + halfWidth - halfHeight;		rectCoords[ 1 ] = lightPos - halfWidth - halfHeight;
		rectCoords[ 2 ] = lightPos - halfWidth + halfHeight;
		rectCoords[ 3 ] = lightPos + halfWidth + halfHeight;
		vec2 uv = LTC_Uv( normal, viewDir, roughness );
		vec4 t1 = texture2D( ltc_1, uv );
		vec4 t2 = texture2D( ltc_2, uv );
		mat3 mInv = mat3(
			vec3( t1.x, 0, t1.y ),
			vec3(    0, 1,    0 ),
			vec3( t1.z, 0, t1.w )
		);
		vec3 fresnel = ( material.specularColorBlended * t2.x + ( material.specularF90 - material.specularColorBlended ) * t2.y );
		reflectedLight.directSpecular += lightColor * fresnel * LTC_Evaluate( normal, viewDir, position, mInv, rectCoords );
		reflectedLight.directDiffuse += lightColor * material.diffuseContribution * LTC_Evaluate( normal, viewDir, position, mat3( 1.0 ), rectCoords );
		#ifdef USE_CLEARCOAT
			vec3 Ncc = geometryClearcoatNormal;
			vec2 uvClearcoat = LTC_Uv( Ncc, viewDir, material.clearcoatRoughness );
			vec4 t1Clearcoat = texture2D( ltc_1, uvClearcoat );
			vec4 t2Clearcoat = texture2D( ltc_2, uvClearcoat );
			mat3 mInvClearcoat = mat3(
				vec3( t1Clearcoat.x, 0, t1Clearcoat.y ),
				vec3(             0, 1,             0 ),
				vec3( t1Clearcoat.z, 0, t1Clearcoat.w )
			);
			vec3 fresnelClearcoat = material.clearcoatF0 * t2Clearcoat.x + ( material.clearcoatF90 - material.clearcoatF0 ) * t2Clearcoat.y;
			clearcoatSpecularDirect += lightColor * fresnelClearcoat * LTC_Evaluate( Ncc, viewDir, position, mInvClearcoat, rectCoords );
		#endif
	}
#endif
void RE_Direct_Physical( const in IncidentLight directLight, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in PhysicalMaterial material, inout ReflectedLight reflectedLight ) {
	float dotNL = saturate( dot( geometryNormal, directLight.direction ) );
	vec3 irradiance = dotNL * directLight.color;
	#ifdef USE_CLEARCOAT
		float dotNLcc = saturate( dot( geometryClearcoatNormal, directLight.direction ) );
		vec3 ccIrradiance = dotNLcc * directLight.color;
		clearcoatSpecularDirect += ccIrradiance * BRDF_GGX_Clearcoat( directLight.direction, geometryViewDir, geometryClearcoatNormal, material );
	#endif
	#ifdef USE_SHEEN
 
 		sheenSpecularDirect += irradiance * BRDF_Sheen( directLight.direction, geometryViewDir, geometryNormal, material.sheenColor, material.sheenRoughness );
 
 		float sheenAlbedoV = IBLSheenBRDF( geometryNormal, geometryViewDir, material.sheenRoughness );
 		float sheenAlbedoL = IBLSheenBRDF( geometryNormal, directLight.direction, material.sheenRoughness );
 
 		float sheenEnergyComp = 1.0 - max3( material.sheenColor ) * max( sheenAlbedoV, sheenAlbedoL );
 
 		irradiance *= sheenEnergyComp;
 
 	#endif
	vec3 specularBRDF = BRDF_GGX( directLight.direction, geometryViewDir, geometryNormal, material );
	#ifdef USE_RETROREFLECTION
		vec3 retroViewDir = reflect( - geometryViewDir, geometryNormal );
		vec3 retroSpecularBRDF = BRDF_GGX( directLight.direction, retroViewDir, geometryNormal, material );
		specularBRDF = mix( specularBRDF, retroSpecularBRDF, saturate( material.retroreflectivity ) );
	#endif
	reflectedLight.directSpecular += irradiance * specularBRDF * material.multiScatteringCompensation;
	vec3 halfDir = normalize( directLight.direction + geometryViewDir );
	float dotVH = saturate( dot( geometryViewDir, halfDir ) );
	vec3 F = F_Schlick( material.specularColor, material.specularF90, dotVH );
	#ifdef USE_RETROREFLECTION
		vec3 retroHalfDir = normalize( directLight.direction + retroViewDir );
		float dotRetroVH = saturate( dot( retroViewDir, retroHalfDir ) );
		vec3 retroF = F_Schlick( material.specularColor, material.specularF90, dotRetroVH );
		F = mix( F, retroF, saturate( material.retroreflectivity ) );
	#endif
	#ifdef USE_DIFFUSE_ROUGHNESS
		vec3 diffuseBRDF = BRDF_EON( directLight.direction, geometryViewDir, geometryNormal, material.diffuseColor, material.diffuseRoughness ) * ( 1.0 - material.metalness );
	#else
		vec3 diffuseBRDF = BRDF_Lambert( material.diffuseContribution );
	#endif
	reflectedLight.directDiffuse += irradiance * diffuseBRDF * ( 1.0 - F );
}
void RE_IndirectDiffuse_Physical( const in vec3 irradiance, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in PhysicalMaterial material, inout ReflectedLight reflectedLight ) {
	vec3 singleScattering = vec3( 0.0 );
	vec3 multiScattering = vec3( 0.0 );
	#ifdef USE_IRIDESCENCE
		computeMultiscatteringIridescence( material.dfg, material.specularColor, material.specularF90, material.iridescence, material.iridescenceF0Dielectric, singleScattering, multiScattering );
	#else
		computeMultiscattering( material.dfg, material.specularColor, material.specularF90, singleScattering, multiScattering );
	#endif
	#ifdef USE_DIFFUSE_ROUGHNESS
		float dotNV = saturate( dot( geometryNormal, geometryViewDir ) );
		vec3 diffuseAlbedo = EON_DirectionalAlbedo( material.diffuseColor, material.diffuseRoughness, dotNV ) * ( 1.0 - material.metalness );
		vec3 diffuse = irradiance * RECIPROCAL_PI * diffuseAlbedo * ( 1.0 - singleScattering - multiScattering );
	#else
		vec3 diffuse = irradiance * BRDF_Lambert( material.diffuseContribution ) * ( 1.0 - singleScattering - multiScattering );
	#endif
	#ifdef USE_SHEEN
		float sheenAlbedo = IBLSheenBRDF( geometryNormal, geometryViewDir, material.sheenRoughness );
		sheenSpecularIndirect += irradiance * material.sheenColor * sheenAlbedo * RECIPROCAL_PI;
		float sheenEnergyComp = 1.0 - max3( material.sheenColor ) * sheenAlbedo;
		diffuse *= sheenEnergyComp;
	#endif
	reflectedLight.indirectDiffuse += diffuse;
}
void RE_IndirectSpecular_Physical( const in vec3 radiance, const in vec3 irradiance, const in vec3 clearcoatRadiance, const in vec3 geometryPosition, const in vec3 geometryNormal, const in vec3 geometryViewDir, const in vec3 geometryClearcoatNormal, const in PhysicalMaterial material, inout ReflectedLight reflectedLight) {
	#ifdef USE_CLEARCOAT
		clearcoatSpecularIndirect += clearcoatRadiance * EnvironmentBRDF( geometryClearcoatNormal, geometryViewDir, material.clearcoatF0, material.clearcoatF90, material.clearcoatRoughness );
	#endif
	#ifdef USE_SHEEN
		sheenSpecularIndirect += irradiance * material.sheenColor * IBLSheenBRDF( geometryNormal, geometryViewDir, material.sheenRoughness ) * RECIPROCAL_PI;
 	#endif
	vec3 singleScatteringDielectric = vec3( 0.0 );
	vec3 multiScatteringDielectric = vec3( 0.0 );
	vec3 singleScatteringMetallic = vec3( 0.0 );
	vec3 multiScatteringMetallic = vec3( 0.0 );
	#ifdef USE_IRIDESCENCE
		computeMultiscatteringIridescence( material.dfg, material.specularColor, material.specularF90, material.iridescence, material.iridescenceF0Dielectric, singleScatteringDielectric, multiScatteringDielectric );
		computeMultiscatteringIridescence( material.dfg, material.diffuseColor, material.specularF90, material.iridescence, material.iridescenceF0Metallic, singleScatteringMetallic, multiScatteringMetallic );
	#else
		computeMultiscattering( material.dfg, material.specularColor, material.specularF90, singleScatteringDielectric, multiScatteringDielectric );
		computeMultiscattering( material.dfg, material.diffuseColor, material.specularF90, singleScatteringMetallic, multiScatteringMetallic );
	#endif
	vec3 singleScattering = mix( singleScatteringDielectric, singleScatteringMetallic, material.metalness );
	vec3 multiScattering = mix( multiScatteringDielectric, multiScatteringMetallic, material.metalness );
	vec3 totalScatteringDielectric = singleScatteringDielectric + multiScatteringDielectric;
	#ifdef USE_DIFFUSE_ROUGHNESS
		float dotNV = saturate( dot( geometryNormal, geometryViewDir ) );
		vec3 diffuse = EON_DirectionalAlbedo( material.diffuseColor, material.diffuseRoughness, dotNV ) * ( 1.0 - material.metalness ) * ( 1.0 - totalScatteringDielectric );
	#else
		vec3 diffuse = material.diffuseContribution * ( 1.0 - totalScatteringDielectric );
	#endif
	vec3 cosineWeightedIrradiance = irradiance * RECIPROCAL_PI;
	vec3 indirectSpecular = radiance * singleScattering;
	indirectSpecular += multiScattering * cosineWeightedIrradiance;
	vec3 indirectDiffuse = diffuse * cosineWeightedIrradiance;
	#ifdef USE_SHEEN
		float sheenAlbedo = IBLSheenBRDF( geometryNormal, geometryViewDir, material.sheenRoughness );
		float sheenEnergyComp = 1.0 - max3( material.sheenColor ) * sheenAlbedo;
		indirectSpecular *= sheenEnergyComp;
		indirectDiffuse *= sheenEnergyComp;
	#endif
	reflectedLight.indirectSpecular += indirectSpecular;
	reflectedLight.indirectDiffuse += indirectDiffuse;
}
#define RE_Direct				RE_Direct_Physical
#define RE_Direct_RectArea		RE_Direct_RectArea_Physical
#define RE_IndirectDiffuse		RE_IndirectDiffuse_Physical
#define RE_IndirectSpecular		RE_IndirectSpecular_Physical
float computeSpecularOcclusion( const in float dotNV, const in float ambientOcclusion, const in float roughness ) {
	return saturate( pow( dotNV + ambientOcclusion, exp2( - 16.0 * roughness - 1.0 ) ) - 1.0 + ambientOcclusion );
}`,Hm=`
vec3 geometryPosition = - vViewPosition;
vec3 geometryNormal = normal;
vec3 geometryViewDir = ( isOrthographic ) ? vec3( 0, 0, 1 ) : normalize( vViewPosition );
vec3 geometryClearcoatNormal = vec3( 0.0 );
#ifdef USE_CLEARCOAT
	geometryClearcoatNormal = clearcoatNormal;
#endif
#ifdef USE_IRIDESCENCE
	float dotNVi = saturate( dot( normal, geometryViewDir ) );
	if ( material.iridescenceThickness == 0.0 ) {
		material.iridescence = 0.0;
	} else {
		material.iridescence = saturate( material.iridescence );
	}
	if ( material.iridescence > 0.0 ) {
		vec3 iridescenceFresnelDielectric = evalIridescence( 1.0, material.iridescenceIOR, dotNVi, material.iridescenceThickness, material.specularColor );
		vec3 iridescenceFresnelMetallic = evalIridescence( 1.0, material.iridescenceIOR, dotNVi, material.iridescenceThickness, material.diffuseColor );
		material.iridescenceFresnel = mix( iridescenceFresnelDielectric, iridescenceFresnelMetallic, material.metalness );
		material.iridescenceF0Dielectric = Schlick_to_F0( iridescenceFresnelDielectric, 1.0, dotNVi );
		material.iridescenceF0Metallic = Schlick_to_F0( iridescenceFresnelMetallic, 1.0, dotNVi );
	}
#endif
#ifdef STANDARD
	float dotNVms = saturate( dot( geometryNormal, geometryViewDir ) );
	material.dfg = texture2D( dfgLUT, vec2( material.roughness, dotNVms ) ).rg;
	#if ( NUM_SUN_LIGHTS > 0 || NUM_DIR_LIGHTS > 0 || NUM_POINT_LIGHTS > 0 || NUM_SPOT_LIGHTS > 0 )
		float EssMs = material.dfg.x + material.dfg.y;
		material.multiScatteringCompensation = 1.0 + material.specularColorBlended * ( 1.0 / EssMs - 1.0 );
	#endif
#endif
IncidentLight directLight;
#if ( NUM_POINT_LIGHTS > 0 ) && defined( RE_Direct )
	PointLight pointLight;
	#if defined( USE_SHADOWMAP ) && NUM_POINT_LIGHT_SHADOWS > 0
	PointLightShadow pointLightShadow;
	#endif
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_POINT_LIGHTS; i ++ ) {
		pointLight = pointLights[ i ];
		getPointLightInfo( pointLight, geometryPosition, directLight );
		#if defined( USE_SHADOWMAP ) && ( UNROLLED_LOOP_INDEX < NUM_POINT_LIGHT_SHADOWS ) && ( defined( SHADOWMAP_TYPE_PCF ) || defined( SHADOWMAP_TYPE_BASIC ) )
		pointLightShadow = pointLightShadows[ i ];
		directLight.color *= ( directLight.visible && receiveShadow ) ? getPointShadow( pointShadowMap[ i ], pointLightShadow.shadowMapSize, pointLightShadow.shadowIntensity, pointLightShadow.shadowBias, pointLightShadow.shadowRadius, vPointShadowCoord[ i ], pointLightShadow.shadowCameraNear, pointLightShadow.shadowCameraFar ) : 1.0;
		#endif
		RE_Direct( directLight, geometryPosition, geometryNormal, geometryViewDir, geometryClearcoatNormal, material, reflectedLight );
	}
	#pragma unroll_loop_end
#endif
#if ( NUM_SPOT_LIGHTS > 0 ) && defined( RE_Direct )
	SpotLight spotLight;
	vec4 spotColor;
	vec3 spotLightCoord;
	bool inSpotLightMap;
	#if defined( USE_SHADOWMAP ) && NUM_SPOT_LIGHT_SHADOWS > 0
	SpotLightShadow spotLightShadow;
	#endif
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_SPOT_LIGHTS; i ++ ) {
		spotLight = spotLights[ i ];
		getSpotLightInfo( spotLight, geometryPosition, directLight );
		#if ( UNROLLED_LOOP_INDEX < NUM_SPOT_LIGHT_SHADOWS_WITH_MAPS )
		#define SPOT_LIGHT_MAP_INDEX UNROLLED_LOOP_INDEX
		#elif ( UNROLLED_LOOP_INDEX < NUM_SPOT_LIGHT_SHADOWS )
		#define SPOT_LIGHT_MAP_INDEX NUM_SPOT_LIGHT_MAPS
		#else
		#define SPOT_LIGHT_MAP_INDEX ( UNROLLED_LOOP_INDEX - NUM_SPOT_LIGHT_SHADOWS + NUM_SPOT_LIGHT_SHADOWS_WITH_MAPS )
		#endif
		#if ( SPOT_LIGHT_MAP_INDEX < NUM_SPOT_LIGHT_MAPS )
			spotLightCoord = vSpotLightCoord[ i ].xyz / vSpotLightCoord[ i ].w;
			inSpotLightMap = all( lessThan( abs( spotLightCoord * 2. - 1. ), vec3( 1.0 ) ) );
			spotColor = texture2D( spotLightMap[ SPOT_LIGHT_MAP_INDEX ], spotLightCoord.xy );
			directLight.color = inSpotLightMap ? directLight.color * spotColor.rgb : directLight.color;
		#endif
		#undef SPOT_LIGHT_MAP_INDEX
		#if defined( USE_SHADOWMAP ) && ( UNROLLED_LOOP_INDEX < NUM_SPOT_LIGHT_SHADOWS )
		spotLightShadow = spotLightShadows[ i ];
		directLight.color *= ( directLight.visible && receiveShadow ) ? getShadow( spotShadowMap[ i ], spotLightShadow.shadowMapSize, spotLightShadow.shadowIntensity, spotLightShadow.shadowBias, spotLightShadow.shadowRadius, vSpotLightCoord[ i ] ) : 1.0;
		#endif
		RE_Direct( directLight, geometryPosition, geometryNormal, geometryViewDir, geometryClearcoatNormal, material, reflectedLight );
	}
	#pragma unroll_loop_end
#endif
#if ( NUM_SUN_LIGHTS > 0 ) && defined( RE_Direct )
	SunLight sunLight;
	#if defined( USE_SHADOWMAP ) && NUM_SUN_LIGHT_SHADOWS > 0
	SunLightShadow sunLightShadow;
	#endif
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_SUN_LIGHTS; i ++ ) {
		sunLight = sunLights[ i ];
		getSunLightInfo( sunLight, directLight );
		#if defined( USE_SHADOWMAP ) && ( UNROLLED_LOOP_INDEX < NUM_SUN_LIGHT_SHADOWS )
		sunLightShadow = sunLightShadows[ i ];
		directLight.color *= ( directLight.visible && receiveShadow ) ? getSunShadow( sunShadowMap[ i ], sunLightShadow, UNROLLED_LOOP_INDEX ) : 1.0;
		#endif
		RE_Direct( directLight, geometryPosition, geometryNormal, geometryViewDir, geometryClearcoatNormal, material, reflectedLight );
	}
	#pragma unroll_loop_end
#endif
#if ( NUM_DIR_LIGHTS > 0 ) && defined( RE_Direct )
	DirectionalLight directionalLight;
	#if defined( USE_SHADOWMAP ) && NUM_DIR_LIGHT_SHADOWS > 0
	DirectionalLightShadow directionalLightShadow;
	#endif
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_DIR_LIGHTS; i ++ ) {
		directionalLight = directionalLights[ i ];
		getDirectionalLightInfo( directionalLight, directLight );
		#if defined( USE_SHADOWMAP ) && ( UNROLLED_LOOP_INDEX < NUM_DIR_LIGHT_SHADOWS )
		directionalLightShadow = directionalLightShadows[ i ];
		directLight.color *= ( directLight.visible && receiveShadow ) ? getShadow( directionalShadowMap[ i ], directionalLightShadow.shadowMapSize, directionalLightShadow.shadowIntensity, directionalLightShadow.shadowBias, directionalLightShadow.shadowRadius, vDirectionalShadowCoord[ i ] ) : 1.0;
		#endif
		RE_Direct( directLight, geometryPosition, geometryNormal, geometryViewDir, geometryClearcoatNormal, material, reflectedLight );
	}
	#pragma unroll_loop_end
#endif
#if ( NUM_RECT_AREA_LIGHTS > 0 ) && defined( RE_Direct_RectArea )
	RectAreaLight rectAreaLight;
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_RECT_AREA_LIGHTS; i ++ ) {
		rectAreaLight = rectAreaLights[ i ];
		RE_Direct_RectArea( rectAreaLight, geometryPosition, geometryNormal, geometryViewDir, geometryClearcoatNormal, material, reflectedLight );
	}
	#pragma unroll_loop_end
#endif
#if defined( RE_IndirectDiffuse )
	vec3 iblIrradiance = vec3( 0.0 );
	vec3 irradiance = getAmbientLightIrradiance( ambientLightColor );
	#if defined( USE_LIGHT_PROBES )
		irradiance += getLightProbeIrradiance( lightProbe, geometryNormal );
	#endif
	#if ( NUM_HEMI_LIGHTS > 0 )
		#pragma unroll_loop_start
		for ( int i = 0; i < NUM_HEMI_LIGHTS; i ++ ) {
			irradiance += getHemisphereLightIrradiance( hemisphereLights[ i ], geometryNormal );
		}
		#pragma unroll_loop_end
	#endif
	#if NUM_LIGHT_PROBE_GRIDS > 0
		vec3 probeWorldPos = ( ( vec4( geometryPosition, 1.0 ) - viewMatrix[ 3 ] ) * viewMatrix ).xyz;
		vec3 probeWorldNormal = transformNormalByInverseViewMatrix( geometryNormal, viewMatrix );
		int probeGrid = - 1;
		#pragma unroll_loop_start
		for ( int i = 0; i < NUM_LIGHT_PROBE_GRIDS; i ++ ) {
			if ( isInsideLightProbeGrid( probeWorldPos, probeWorldNormal, probesMin[ i ], probesMax[ i ], probesResolution[ i ] ) ) probeGrid = UNROLLED_LOOP_INDEX;
		}
		#pragma unroll_loop_end
		#pragma unroll_loop_start
		for ( int i = 0; i < NUM_LIGHT_PROBE_GRIDS; i ++ ) {
			if ( probeGrid == UNROLLED_LOOP_INDEX ) irradiance += getLightProbeGridIrradiance( probesSH[ i ], probesMin[ i ], probesMax[ i ], probesResolution[ i ], probeWorldPos, probeWorldNormal );
		}
		#pragma unroll_loop_end
	#endif
#endif
#if defined( RE_IndirectSpecular )
	vec3 radiance = vec3( 0.0 );
	vec3 clearcoatRadiance = vec3( 0.0 );
#endif`,Gm=`#if defined( RE_IndirectDiffuse )
	#ifdef USE_LIGHTMAP
		vec4 lightMapTexel = texture2D( lightMap, vLightMapUv );
		vec3 lightMapIrradiance = lightMapTexel.rgb * lightMapIntensity;
		irradiance += lightMapIrradiance;
	#endif
	#if defined( USE_ENVMAP ) && defined( ENVMAP_TYPE_PMREM )
		#if defined( STANDARD ) || defined( LAMBERT ) || defined( PHONG )
			iblIrradiance += getIBLIrradiance( geometryNormal );
		#endif
	#endif
#endif
#if defined( USE_ENVMAP ) && defined( RE_IndirectSpecular )
	#ifdef USE_ANISOTROPY
		vec3 iblRadiance = getIBLAnisotropyRadiance( geometryViewDir, geometryNormal, material.roughness, material.anisotropyB, material.anisotropy );
	#else
		vec3 iblRadiance = getIBLRadiance( geometryViewDir, geometryNormal, material.roughness );
	#endif
	#ifdef USE_RETROREFLECTION
		#ifdef USE_ANISOTROPY
			vec3 retroIBLRadiance = getIBLAnisotropyRetroRadiance( geometryViewDir, geometryNormal, material.roughness, material.anisotropyB, material.anisotropy );
		#else
			vec3 retroIBLRadiance = getIBLRetroRadiance( geometryViewDir, geometryNormal, material.roughness );
		#endif
		iblRadiance = mix( iblRadiance, retroIBLRadiance, saturate( material.retroreflectivity ) );
	#endif
	radiance += iblRadiance;
	#ifdef USE_CLEARCOAT
		clearcoatRadiance += getIBLRadiance( geometryViewDir, geometryClearcoatNormal, material.clearcoatRoughness );
	#endif
#endif`,Wm=`#if defined( RE_IndirectDiffuse )
	#if defined( LAMBERT ) || defined( PHONG )
		irradiance += iblIrradiance;
	#endif
	RE_IndirectDiffuse( irradiance, geometryPosition, geometryNormal, geometryViewDir, geometryClearcoatNormal, material, reflectedLight );
#endif
#if defined( RE_IndirectSpecular )
	RE_IndirectSpecular( radiance, iblIrradiance, clearcoatRadiance, geometryPosition, geometryNormal, geometryViewDir, geometryClearcoatNormal, material, reflectedLight );
#endif`,$m=`#if NUM_LIGHT_PROBE_GRIDS > 0
uniform highp sampler3D probesSH[ NUM_LIGHT_PROBE_GRIDS ];
uniform vec3 probesMin[ NUM_LIGHT_PROBE_GRIDS ];
uniform vec3 probesMax[ NUM_LIGHT_PROBE_GRIDS ];
uniform vec3 probesResolution[ NUM_LIGHT_PROBE_GRIDS ];
bool isInsideLightProbeGrid( vec3 worldPos, vec3 worldNormal, vec3 probesMin, vec3 probesMax, vec3 probesResolution ) {
	vec3 spacing = ( probesMax - probesMin ) / probesResolution;
	vec3 samplePos = worldPos + worldNormal * spacing * 0.5;
	vec3 margin = spacing * 0.01;
	return all( greaterThanEqual( samplePos, probesMin - margin ) ) && all( lessThanEqual( samplePos, probesMax + margin ) );
}
vec3 getLightProbeGridIrradiance( highp sampler3D probesSH, vec3 probesMin, vec3 probesMax, vec3 probesResolution, vec3 worldPos, vec3 worldNormal ) {
	vec3 res = probesResolution;
	vec3 gridRange = probesMax - probesMin;
	vec3 probeSpacing = gridRange / res;
	vec3 samplePos = worldPos + worldNormal * probeSpacing * 0.5;
	vec3 uvw = clamp( ( samplePos - probesMin ) / gridRange, 0.5 / res, 1.0 - 0.5 / res );
	float nz          = res.z;
	float paddedSlices = nz + 2.0;
	float atlasDepth  = 7.0 * paddedSlices;
	float uvZBase     = uvw.z * nz + 1.0;
	vec4 s0 = texture( probesSH, vec3( uvw.xy, ( uvZBase                       ) / atlasDepth ) );
	vec4 s1 = texture( probesSH, vec3( uvw.xy, ( uvZBase +       paddedSlices   ) / atlasDepth ) );
	vec4 s2 = texture( probesSH, vec3( uvw.xy, ( uvZBase + 2.0 * paddedSlices   ) / atlasDepth ) );
	vec4 s3 = texture( probesSH, vec3( uvw.xy, ( uvZBase + 3.0 * paddedSlices   ) / atlasDepth ) );
	vec4 s4 = texture( probesSH, vec3( uvw.xy, ( uvZBase + 4.0 * paddedSlices   ) / atlasDepth ) );
	vec4 s5 = texture( probesSH, vec3( uvw.xy, ( uvZBase + 5.0 * paddedSlices   ) / atlasDepth ) );
	vec4 s6 = texture( probesSH, vec3( uvw.xy, ( uvZBase + 6.0 * paddedSlices   ) / atlasDepth ) );
	vec3 c0 = s0.xyz;
	vec3 c1 = vec3( s0.w, s1.xy );
	vec3 c2 = vec3( s1.zw, s2.x );
	vec3 c3 = s2.yzw;
	vec3 c4 = s3.xyz;
	vec3 c5 = vec3( s3.w, s4.xy );
	vec3 c6 = vec3( s4.zw, s5.x );
	vec3 c7 = s5.yzw;
	vec3 c8 = s6.xyz;
	float x = worldNormal.x, y = worldNormal.y, z = worldNormal.z;
	vec3 result = c0 * 0.886227;
	result += c1 * 2.0 * 0.511664 * y;
	result += c2 * 2.0 * 0.511664 * z;
	result += c3 * 2.0 * 0.511664 * x;
	result += c4 * 2.0 * 0.429043 * x * y;
	result += c5 * 2.0 * 0.429043 * y * z;
	result += c6 * ( 0.743125 * z * z - 0.247708 );
	result += c7 * 2.0 * 0.429043 * x * z;
	result += c8 * 0.429043 * ( x * x - y * y );
	return max( result, vec3( 0.0 ) );
}
#endif`,Xm=`#if defined( USE_LOGARITHMIC_DEPTH_BUFFER )
	gl_FragDepth = vIsPerspective == 0.0 ? gl_FragCoord.z : log2( vFragDepth ) * logDepthBufFC * 0.5;
#endif`,qm=`#if defined( USE_LOGARITHMIC_DEPTH_BUFFER )
	uniform float logDepthBufFC;
	varying float vFragDepth;
	varying float vIsPerspective;
#endif`,Ym=`#ifdef USE_LOGARITHMIC_DEPTH_BUFFER
	varying float vFragDepth;
	varying float vIsPerspective;
#endif`,Zm=`#ifdef USE_LOGARITHMIC_DEPTH_BUFFER
	vFragDepth = 1.0 + gl_Position.w;
	vIsPerspective = float( isPerspectiveMatrix( projectionMatrix ) );
#endif`,Jm=`#ifdef USE_MAP
	vec4 sampledDiffuseColor = texture2D( map, vMapUv );
	#ifdef DECODE_VIDEO_TEXTURE
		sampledDiffuseColor = sRGBTransferEOTF( sampledDiffuseColor );
	#endif
	diffuseColor *= sampledDiffuseColor;
#endif`,jm=`#ifdef USE_MAP
	uniform sampler2D map;
#endif`,Km=`#if defined( USE_MAP ) || defined( USE_ALPHAMAP )
	#if defined( USE_POINTS_UV )
		vec2 uv = vUv;
	#else
		vec2 uv = ( uvTransform * vec3( gl_PointCoord.x, 1.0 - gl_PointCoord.y, 1 ) ).xy;
	#endif
#endif
#ifdef USE_MAP
	diffuseColor *= texture2D( map, uv );
#endif
#ifdef USE_ALPHAMAP
	diffuseColor.a *= texture2D( alphaMap, uv ).g;
#endif`,Qm=`#if defined( USE_POINTS_UV )
	varying vec2 vUv;
#else
	#if defined( USE_MAP ) || defined( USE_ALPHAMAP )
		uniform mat3 uvTransform;
	#endif
#endif
#ifdef USE_MAP
	uniform sampler2D map;
#endif
#ifdef USE_ALPHAMAP
	uniform sampler2D alphaMap;
#endif`,tg=`float metalnessFactor = metalness;
#ifdef USE_METALNESSMAP
	vec4 texelMetalness = texture2D( metalnessMap, vMetalnessMapUv );
	metalnessFactor *= texelMetalness.b;
#endif`,eg=`#ifdef USE_METALNESSMAP
	uniform sampler2D metalnessMap;
#endif`,ng=`#ifdef USE_INSTANCING_MORPH
	float morphTargetInfluences[ MORPHTARGETS_COUNT ];
	float morphTargetBaseInfluence = texelFetch( morphTexture, ivec2( 0, gl_InstanceID ), 0 ).r;
	for ( int i = 0; i < MORPHTARGETS_COUNT; i ++ ) {
		morphTargetInfluences[i] =  texelFetch( morphTexture, ivec2( i + 1, gl_InstanceID ), 0 ).r;
	}
#endif`,ig=`#if defined( USE_MORPHCOLORS )
	#if defined( USE_COLOR_ALPHA )
		vColor *= morphTargetBaseInfluence;
	#elif defined( USE_COLOR )
		vColor.rgb *= morphTargetBaseInfluence;
	#endif
	for ( int i = 0; i < MORPHTARGETS_COUNT; i ++ ) {
		#if defined( USE_COLOR_ALPHA )
			if ( morphTargetInfluences[ i ] != 0.0 ) vColor += getMorph( gl_VertexID, i, 2 ) * morphTargetInfluences[ i ];
		#elif defined( USE_COLOR )
			if ( morphTargetInfluences[ i ] != 0.0 ) vColor.rgb += getMorph( gl_VertexID, i, 2 ).rgb * morphTargetInfluences[ i ];
		#endif
	}
#endif`,sg=`#ifdef USE_MORPHNORMALS
	objectNormal *= morphTargetBaseInfluence;
	for ( int i = 0; i < MORPHTARGETS_COUNT; i ++ ) {
		if ( morphTargetInfluences[ i ] != 0.0 ) objectNormal += getMorph( gl_VertexID, i, 1 ).xyz * morphTargetInfluences[ i ];
	}
#endif`,rg=`#ifdef USE_MORPHTARGETS
	#ifndef USE_INSTANCING_MORPH
		uniform float morphTargetBaseInfluence;
		uniform float morphTargetInfluences[ MORPHTARGETS_COUNT ];
	#endif
	uniform sampler2DArray morphTargetsTexture;
	uniform ivec2 morphTargetsTextureSize;
	vec4 getMorph( const in int vertexIndex, const in int morphTargetIndex, const in int offset ) {
		int texelIndex = vertexIndex * MORPHTARGETS_TEXTURE_STRIDE + offset;
		int y = texelIndex / morphTargetsTextureSize.x;
		int x = texelIndex - y * morphTargetsTextureSize.x;
		ivec3 morphUV = ivec3( x, y, morphTargetIndex );
		return texelFetch( morphTargetsTexture, morphUV, 0 );
	}
#endif`,ag=`#ifdef USE_MORPHTARGETS
	transformed *= morphTargetBaseInfluence;
	for ( int i = 0; i < MORPHTARGETS_COUNT; i ++ ) {
		if ( morphTargetInfluences[ i ] != 0.0 ) transformed += getMorph( gl_VertexID, i, 0 ).xyz * morphTargetInfluences[ i ];
	}
#endif`,og=`float faceDirection = gl_FrontFacing ? 1.0 : - 1.0;
#ifdef FLAT_SHADED
	vec3 fdx = dFdx( vViewPosition );
	vec3 fdy = dFdy( vViewPosition );
	vec3 normal = normalize( cross( fdx, fdy ) );
#else
	vec3 normal = normalize( vNormal );
	#ifdef DOUBLE_SIDED
		normal *= faceDirection;
	#endif
#endif
#if defined( USE_NORMALMAP_TANGENTSPACE ) || defined( USE_CLEARCOAT_NORMALMAP ) || defined( USE_ANISOTROPY )
	#ifdef USE_TANGENT
		mat3 tbn = mat3( normalize( vTangent ), normalize( vBitangent ), normal );
	#else
		mat3 tbn = getTangentFrame( - vViewPosition, normal,
		#if defined( USE_NORMALMAP )
			vNormalMapUv
		#elif defined( USE_CLEARCOAT_NORMALMAP )
			vClearcoatNormalMapUv
		#else
			vUv
		#endif
		);
	#endif
	#ifdef DOUBLE_SIDED
		tbn[0] *= faceDirection;
		tbn[1] *= faceDirection;
	#endif
#endif
#ifdef USE_CLEARCOAT_NORMALMAP
	#ifdef USE_TANGENT
		mat3 tbn2 = mat3( normalize( vTangent ), normalize( vBitangent ), normal );
	#else
		mat3 tbn2 = getTangentFrame( - vViewPosition, normal, vClearcoatNormalMapUv );
	#endif
	#ifdef DOUBLE_SIDED
		tbn2[0] *= faceDirection;
		tbn2[1] *= faceDirection;
	#endif
#endif
vec3 nonPerturbedNormal = normal;`,lg=`#ifdef USE_NORMALMAP_OBJECTSPACE
	normal = texture2D( normalMap, vNormalMapUv ).xyz * 2.0 - 1.0;
	#ifdef FLIP_SIDED
		normal = - normal;
	#endif
	#ifdef DOUBLE_SIDED
		normal = normal * faceDirection;
	#endif
	normal = normalize( normalMatrix * normal );
#elif defined( USE_NORMALMAP_TANGENTSPACE )
	vec3 mapN = texture2D( normalMap, vNormalMapUv ).xyz * 2.0 - 1.0;
	#if defined( USE_PACKED_NORMALMAP )
		mapN = vec3( mapN.xy, sqrt( saturate( 1.0 - dot( mapN.xy, mapN.xy ) ) ) );
	#endif
	mapN.xy *= normalScale;
	normal = normalize( tbn * mapN );
#elif defined( USE_BUMPMAP )
	normal = perturbNormalArb( - vViewPosition, normal, dHdxy_fwd(), faceDirection );
#endif`,cg=`#ifndef FLAT_SHADED
	varying vec3 vNormal;
	#ifdef USE_TANGENT
		varying vec3 vTangent;
		varying vec3 vBitangent;
	#endif
#endif`,hg=`#ifndef FLAT_SHADED
	varying vec3 vNormal;
	#ifdef USE_TANGENT
		varying vec3 vTangent;
		varying vec3 vBitangent;
	#endif
#endif`,ug=`#ifndef FLAT_SHADED
	vNormal = normalize( transformedNormal );
	#ifdef USE_TANGENT
		vTangent = normalize( transformedTangent );
		vBitangent = normalize( cross( vNormal, vTangent ) * tangent.w );
		#ifdef FLIP_SIDED
			vBitangent = - vBitangent;
		#endif
	#endif
#endif`,dg=`#ifdef USE_NORMALMAP
	uniform sampler2D normalMap;
	uniform vec2 normalScale;
#endif
#ifdef USE_NORMALMAP_OBJECTSPACE
	uniform mat3 normalMatrix;
#endif
#if ! defined ( USE_TANGENT ) && ( defined ( USE_NORMALMAP_TANGENTSPACE ) || defined ( USE_CLEARCOAT_NORMALMAP ) || defined( USE_ANISOTROPY ) )
	mat3 getTangentFrame( vec3 eye_pos, vec3 surf_norm, vec2 uv ) {
		vec3 q0 = dFdx( eye_pos.xyz );
		vec3 q1 = dFdy( eye_pos.xyz );
		vec2 st0 = dFdx( uv.st );
		vec2 st1 = dFdy( uv.st );
		vec3 N = surf_norm;
		vec3 q1perp = cross( q1, N );
		vec3 q0perp = cross( N, q0 );
		vec3 T = q1perp * st0.x + q0perp * st1.x;
		vec3 B = q1perp * st0.y + q0perp * st1.y;
		float det = max( dot( T, T ), dot( B, B ) );
		float scale = ( det == 0.0 ) ? 0.0 : inversesqrt( det );
		return mat3( T * scale, B * scale, N );
	}
#endif`,fg=`#ifdef USE_CLEARCOAT
	vec3 clearcoatNormal = nonPerturbedNormal;
#endif`,pg=`#ifdef USE_CLEARCOAT_NORMALMAP
	vec3 clearcoatMapN = texture2D( clearcoatNormalMap, vClearcoatNormalMapUv ).xyz * 2.0 - 1.0;
	clearcoatMapN.xy *= clearcoatNormalScale;
	clearcoatNormal = normalize( tbn2 * clearcoatMapN );
#endif`,mg=`#ifdef USE_CLEARCOATMAP
	uniform sampler2D clearcoatMap;
#endif
#ifdef USE_CLEARCOAT_NORMALMAP
	uniform sampler2D clearcoatNormalMap;
	uniform vec2 clearcoatNormalScale;
#endif
#ifdef USE_CLEARCOAT_ROUGHNESSMAP
	uniform sampler2D clearcoatRoughnessMap;
#endif`,gg=`#ifdef USE_IRIDESCENCEMAP
	uniform sampler2D iridescenceMap;
#endif
#ifdef USE_IRIDESCENCE_THICKNESSMAP
	uniform sampler2D iridescenceThicknessMap;
#endif`,_g=`#ifdef OPAQUE
diffuseColor.a = 1.0;
#endif
#ifdef USE_TRANSMISSION
diffuseColor.a *= material.transmissionAlpha;
#endif
gl_FragColor = vec4( outgoingLight, diffuseColor.a );`,xg=`vec3 packNormalToRGB( const in vec3 normal ) {
	return normalize( normal ) * 0.5 + 0.5;
}
vec3 unpackRGBToNormal( const in vec3 rgb ) {
	return 2.0 * rgb.xyz - 1.0;
}
const float PackUpscale = 256. / 255.;const float UnpackDownscale = 255. / 256.;const float ShiftRight8 = 1. / 256.;
const float Inv255 = 1. / 255.;
const vec4 PackFactors = vec4( 1.0, 256.0, 256.0 * 256.0, 256.0 * 256.0 * 256.0 );
const vec2 UnpackFactors2 = vec2( UnpackDownscale, 1.0 / PackFactors.g );
const vec3 UnpackFactors3 = vec3( UnpackDownscale / PackFactors.rg, 1.0 / PackFactors.b );
const vec4 UnpackFactors4 = vec4( UnpackDownscale / PackFactors.rgb, 1.0 / PackFactors.a );
vec4 packDepthToRGBA( const in float v ) {
	if( v <= 0.0 )
		return vec4( 0., 0., 0., 0. );
	if( v >= 1.0 )
		return vec4( 1., 1., 1., 1. );
	float vuf;
	float af = modf( v * PackFactors.a, vuf );
	float bf = modf( vuf * ShiftRight8, vuf );
	float gf = modf( vuf * ShiftRight8, vuf );
	return vec4( vuf * Inv255, gf * PackUpscale, bf * PackUpscale, af );
}
vec3 packDepthToRGB( const in float v ) {
	if( v <= 0.0 )
		return vec3( 0., 0., 0. );
	if( v >= 1.0 )
		return vec3( 1., 1., 1. );
	float vuf;
	float bf = modf( v * PackFactors.b, vuf );
	float gf = modf( vuf * ShiftRight8, vuf );
	return vec3( vuf * Inv255, gf * PackUpscale, bf );
}
vec2 packDepthToRG( const in float v ) {
	if( v <= 0.0 )
		return vec2( 0., 0. );
	if( v >= 1.0 )
		return vec2( 1., 1. );
	float vuf;
	float gf = modf( v * 256., vuf );
	return vec2( vuf * Inv255, gf );
}
float unpackRGBAToDepth( const in vec4 v ) {
	return dot( v, UnpackFactors4 );
}
float unpackRGBToDepth( const in vec3 v ) {
	return dot( v, UnpackFactors3 );
}
float unpackRGToDepth( const in vec2 v ) {
	return v.r * UnpackFactors2.r + v.g * UnpackFactors2.g;
}
vec4 pack2HalfToRGBA( const in vec2 v ) {
	vec4 r = vec4( v.x, fract( v.x * 255.0 ), v.y, fract( v.y * 255.0 ) );
	return vec4( r.x - r.y / 255.0, r.y, r.z - r.w / 255.0, r.w );
}
vec2 unpackRGBATo2Half( const in vec4 v ) {
	return vec2( v.x + ( v.y / 255.0 ), v.z + ( v.w / 255.0 ) );
}
float viewZToOrthographicDepth( const in float viewZ, const in float near, const in float far ) {
	return ( viewZ + near ) / ( near - far );
}
float orthographicDepthToViewZ( const in float depth, const in float near, const in float far ) {
	#ifdef USE_REVERSED_DEPTH_BUFFER
	
		return depth * ( far - near ) - far;
	#else
		return depth * ( near - far ) - near;
	#endif
}
float viewZToPerspectiveDepth( const in float viewZ, const in float near, const in float far ) {
	return ( ( near + viewZ ) * far ) / ( ( far - near ) * viewZ );
}
float perspectiveDepthToViewZ( const in float depth, const in float near, const in float far ) {
	
	#ifdef USE_REVERSED_DEPTH_BUFFER
		return ( near * far ) / ( ( near - far ) * depth - near );
	#else
		return ( near * far ) / ( ( far - near ) * depth - far );
	#endif
}`,vg=`#ifdef PREMULTIPLIED_ALPHA
	gl_FragColor.rgb *= gl_FragColor.a;
#endif`,yg=`vec4 mvPosition = vec4( transformed, 1.0 );
#ifdef USE_BATCHING
	mvPosition = batchingMatrix * mvPosition;
#endif
#ifdef USE_INSTANCING
	mvPosition = instanceMatrix * mvPosition;
#endif
mvPosition = modelViewMatrix * mvPosition;
gl_Position = projectionMatrix * mvPosition;`,bg=`#ifdef DITHERING
	gl_FragColor.rgb = dithering( gl_FragColor.rgb );
#endif`,Sg=`#ifdef DITHERING
	vec3 dithering( vec3 color ) {
		float grid_position = rand( gl_FragCoord.xy );
		vec3 dither_shift_RGB = vec3( 0.25 / 255.0, -0.25 / 255.0, 0.25 / 255.0 );
		dither_shift_RGB = mix( 2.0 * dither_shift_RGB, -2.0 * dither_shift_RGB, grid_position );
		return color + dither_shift_RGB;
	}
#endif`,Mg=`float roughnessFactor = roughness;
#ifdef USE_ROUGHNESSMAP
	vec4 texelRoughness = texture2D( roughnessMap, vRoughnessMapUv );
	roughnessFactor *= texelRoughness.g;
#endif`,wg=`#ifdef USE_ROUGHNESSMAP
	uniform sampler2D roughnessMap;
#endif`,Eg=`#if NUM_SPOT_LIGHT_COORDS > 0
	varying vec4 vSpotLightCoord[ NUM_SPOT_LIGHT_COORDS ];
#endif
#if NUM_SPOT_LIGHT_MAPS > 0
	uniform sampler2D spotLightMap[ NUM_SPOT_LIGHT_MAPS ];
#endif
#ifdef USE_SHADOWMAP
	#if NUM_SUN_LIGHT_SHADOWS > 0
		#define SUN_LIGHT_CASCADES 2
		#if defined( SHADOWMAP_TYPE_PCF )
			uniform sampler2DShadow sunShadowMap[ NUM_SUN_LIGHT_SHADOWS ];
		#else
			uniform sampler2D sunShadowMap[ NUM_SUN_LIGHT_SHADOWS ];
		#endif
		uniform mat4 sunShadowMatrix[ NUM_SUN_LIGHT_SHADOWS * SUN_LIGHT_CASCADES ];
		uniform vec4 sunShadowCascade[ NUM_SUN_LIGHT_SHADOWS * SUN_LIGHT_CASCADES ];
		varying vec4 vSunShadowWorldPosition;
		varying vec3 vSunShadowWorldNormal;
		struct SunLightShadow {
			float shadowIntensity;
			float shadowBias;
			float shadowNormalBias;
			float shadowRadius;
			vec2 shadowMapSize;
		};
		uniform SunLightShadow sunLightShadows[ NUM_SUN_LIGHT_SHADOWS ];
	#endif
	#if NUM_DIR_LIGHT_SHADOWS > 0
		#if defined( SHADOWMAP_TYPE_PCF )
			uniform sampler2DShadow directionalShadowMap[ NUM_DIR_LIGHT_SHADOWS ];
		#else
			uniform sampler2D directionalShadowMap[ NUM_DIR_LIGHT_SHADOWS ];
		#endif
		varying vec4 vDirectionalShadowCoord[ NUM_DIR_LIGHT_SHADOWS ];
		struct DirectionalLightShadow {
			float shadowIntensity;
			float shadowBias;
			float shadowNormalBias;
			float shadowRadius;
			vec2 shadowMapSize;
		};
		uniform DirectionalLightShadow directionalLightShadows[ NUM_DIR_LIGHT_SHADOWS ];
	#endif
	#if NUM_SPOT_LIGHT_SHADOWS > 0
		#if defined( SHADOWMAP_TYPE_PCF )
			uniform sampler2DShadow spotShadowMap[ NUM_SPOT_LIGHT_SHADOWS ];
		#else
			uniform sampler2D spotShadowMap[ NUM_SPOT_LIGHT_SHADOWS ];
		#endif
		struct SpotLightShadow {
			float shadowIntensity;
			float shadowBias;
			float shadowNormalBias;
			float shadowRadius;
			vec2 shadowMapSize;
		};
		uniform SpotLightShadow spotLightShadows[ NUM_SPOT_LIGHT_SHADOWS ];
	#endif
	#if NUM_POINT_LIGHT_SHADOWS > 0
		#if defined( SHADOWMAP_TYPE_PCF )
			uniform samplerCubeShadow pointShadowMap[ NUM_POINT_LIGHT_SHADOWS ];
		#elif defined( SHADOWMAP_TYPE_BASIC )
			uniform samplerCube pointShadowMap[ NUM_POINT_LIGHT_SHADOWS ];
		#endif
		varying vec4 vPointShadowCoord[ NUM_POINT_LIGHT_SHADOWS ];
		struct PointLightShadow {
			float shadowIntensity;
			float shadowBias;
			float shadowNormalBias;
			float shadowRadius;
			vec2 shadowMapSize;
			float shadowCameraNear;
			float shadowCameraFar;
		};
		uniform PointLightShadow pointLightShadows[ NUM_POINT_LIGHT_SHADOWS ];
	#endif
	#if defined( SHADOWMAP_TYPE_PCF )
		float interleavedGradientNoise( vec2 position ) {
			return fract( 52.9829189 * fract( dot( position, vec2( 0.06711056, 0.00583715 ) ) ) );
		}
		vec2 vogelDiskSample( int sampleIndex, int samplesCount, float phi ) {
			const float goldenAngle = 2.399963229728653;
			float r = sqrt( ( float( sampleIndex ) + 0.5 ) / float( samplesCount ) );
			float theta = float( sampleIndex ) * goldenAngle + phi;
			return vec2( cos( theta ), sin( theta ) ) * r;
		}
	#endif
	#if defined( SHADOWMAP_TYPE_PCF )
		float getShadow( sampler2DShadow shadowMap, vec2 shadowMapSize, float shadowIntensity, float shadowBias, float shadowRadius, vec4 shadowCoord ) {
			float shadow = 1.0;
			shadowCoord.xyz /= shadowCoord.w;
			#ifdef USE_REVERSED_DEPTH_BUFFER
				shadowCoord.z -= shadowBias;
			#else
				shadowCoord.z += shadowBias;
			#endif
			bool inFrustum = shadowCoord.x >= 0.0 && shadowCoord.x <= 1.0 && shadowCoord.y >= 0.0 && shadowCoord.y <= 1.0;
			bool frustumTest = inFrustum && shadowCoord.z <= 1.0;
			if ( frustumTest ) {
				vec2 texelSize = vec2( 1.0 ) / shadowMapSize;
				vec2 radius = shadowRadius * texelSize;
				float phi = interleavedGradientNoise( gl_FragCoord.xy ) * PI2;
				shadow = (
					texture( shadowMap, vec3( shadowCoord.xy + vogelDiskSample( 0, 5, phi ) * radius, shadowCoord.z ) ) +
					texture( shadowMap, vec3( shadowCoord.xy + vogelDiskSample( 1, 5, phi ) * radius, shadowCoord.z ) ) +
					texture( shadowMap, vec3( shadowCoord.xy + vogelDiskSample( 2, 5, phi ) * radius, shadowCoord.z ) ) +
					texture( shadowMap, vec3( shadowCoord.xy + vogelDiskSample( 3, 5, phi ) * radius, shadowCoord.z ) ) +
					texture( shadowMap, vec3( shadowCoord.xy + vogelDiskSample( 4, 5, phi ) * radius, shadowCoord.z ) )
				) * 0.2;
			}
			return mix( 1.0, shadow, shadowIntensity );
		}
	#elif defined( SHADOWMAP_TYPE_VSM )
		float getShadow( sampler2D shadowMap, vec2 shadowMapSize, float shadowIntensity, float shadowBias, float shadowRadius, vec4 shadowCoord ) {
			float shadow = 1.0;
			shadowCoord.xyz /= shadowCoord.w;
			#ifdef USE_REVERSED_DEPTH_BUFFER
				shadowCoord.z -= shadowBias;
			#else
				shadowCoord.z += shadowBias;
			#endif
			bool inFrustum = shadowCoord.x >= 0.0 && shadowCoord.x <= 1.0 && shadowCoord.y >= 0.0 && shadowCoord.y <= 1.0;
			bool frustumTest = inFrustum && shadowCoord.z <= 1.0;
			if ( frustumTest ) {
				vec2 distribution = texture2D( shadowMap, shadowCoord.xy ).rg;
				float mean = distribution.x;
				float variance = distribution.y * distribution.y;
				#ifdef USE_REVERSED_DEPTH_BUFFER
					float hard_shadow = step( mean, shadowCoord.z );
				#else
					float hard_shadow = step( shadowCoord.z, mean );
				#endif
				
				if ( hard_shadow == 1.0 ) {
					shadow = 1.0;
				} else {
					variance = max( variance, 0.0000001 );
					float d = shadowCoord.z - mean;
					float p_max = variance / ( variance + d * d );
					p_max = clamp( ( p_max - 0.3 ) / 0.65, 0.0, 1.0 );
					shadow = max( hard_shadow, p_max );
				}
			}
			return mix( 1.0, shadow, shadowIntensity );
		}
	#else
		float getShadow( sampler2D shadowMap, vec2 shadowMapSize, float shadowIntensity, float shadowBias, float shadowRadius, vec4 shadowCoord ) {
			float shadow = 1.0;
			shadowCoord.xyz /= shadowCoord.w;
			#ifdef USE_REVERSED_DEPTH_BUFFER
				shadowCoord.z -= shadowBias;
			#else
				shadowCoord.z += shadowBias;
			#endif
			bool inFrustum = shadowCoord.x >= 0.0 && shadowCoord.x <= 1.0 && shadowCoord.y >= 0.0 && shadowCoord.y <= 1.0;
			bool frustumTest = inFrustum && shadowCoord.z <= 1.0;
			if ( frustumTest ) {
				float depth = texture2D( shadowMap, shadowCoord.xy ).r;
				#ifdef USE_REVERSED_DEPTH_BUFFER
					shadow = step( depth, shadowCoord.z );
				#else
					shadow = step( shadowCoord.z, depth );
				#endif
			}
			return mix( 1.0, shadow, shadowIntensity );
		}
	#endif
	#if NUM_SUN_LIGHT_SHADOWS > 0
		float getSunShadow(
			#if defined( SHADOWMAP_TYPE_PCF )
				sampler2DShadow shadowMap,
			#else
				sampler2D shadowMap,
			#endif
			SunLightShadow sunLightShadow,
			int shadowIndex
		) {
			vec4 shadowWorldPosition = vec4( vSunShadowWorldPosition.xyz + vSunShadowWorldNormal * sunLightShadow.shadowNormalBias, 1.0 );
			float viewDepth = vSunShadowWorldPosition.w;
			int cascadeOffset = shadowIndex * SUN_LIGHT_CASCADES;
			float shadow = 1.0;
			for ( int i = SUN_LIGHT_CASCADES - 1; i >= 0; i -- ) {
				vec4 cascade = sunShadowCascade[ cascadeOffset + i ];
				if ( viewDepth >= cascade.x && viewDepth < cascade.y ) {
					float cascadeShadow = getShadow(
						shadowMap,
						sunLightShadow.shadowMapSize,
						sunLightShadow.shadowIntensity,
						sunLightShadow.shadowBias,
						sunLightShadow.shadowRadius,
						sunShadowMatrix[ cascadeOffset + i ] * shadowWorldPosition
					);
					shadow = mix( cascadeShadow, shadow, smoothstep( cascade.z, cascade.y, viewDepth ) );
				}
			}
			return shadow;
		}
	#endif
	#if NUM_POINT_LIGHT_SHADOWS > 0
	#if defined( SHADOWMAP_TYPE_PCF )
	float getPointShadow( samplerCubeShadow shadowMap, vec2 shadowMapSize, float shadowIntensity, float shadowBias, float shadowRadius, vec4 shadowCoord, float shadowCameraNear, float shadowCameraFar ) {
		float shadow = 1.0;
		vec3 lightToPosition = shadowCoord.xyz;
		vec3 bd3D = normalize( lightToPosition );
		vec3 absVec = abs( lightToPosition );
		float viewSpaceZ = max( max( absVec.x, absVec.y ), absVec.z );
		if ( viewSpaceZ - shadowCameraFar <= 0.0 && viewSpaceZ - shadowCameraNear >= 0.0 ) {
			float lightDistance = length( lightToPosition );
			float depthRange = shadowCameraFar - shadowCameraNear;
			#ifdef USE_REVERSED_DEPTH_BUFFER
				float depthA = - shadowCameraNear / depthRange - shadowBias;
				float depthB = shadowCameraNear * shadowCameraFar / ( depthRange * lightDistance );
			#else
				float depthA = shadowCameraFar / depthRange + shadowBias;
				float depthB = - shadowCameraNear * shadowCameraFar / ( depthRange * lightDistance );
			#endif
			float texelSize = shadowRadius / shadowMapSize.x;
			vec3 absDir = abs( bd3D );
			vec3 tangent = absDir.x > absDir.z ? vec3( 0.0, 1.0, 0.0 ) : vec3( 1.0, 0.0, 0.0 );
			tangent = normalize( cross( bd3D, tangent ) );
			vec3 bitangent = cross( bd3D, tangent );
			float phi = interleavedGradientNoise( gl_FragCoord.xy ) * PI2;
			shadow = 0.0;
			for ( int i = 0; i < 5; i ++ ) {
				vec2 offset = vogelDiskSample( i, 5, phi );
				vec3 direction = bd3D + ( tangent * offset.x + bitangent * offset.y ) * texelSize;
				vec3 absDirection = abs( direction );
				float dp = depthA + depthB / max( max( absDirection.x, absDirection.y ), absDirection.z );
				shadow += texture( shadowMap, vec4( direction, dp ) );
			}
			shadow *= 0.2;
		}
		return mix( 1.0, shadow, shadowIntensity );
	}
	#elif defined( SHADOWMAP_TYPE_BASIC )
	float getPointShadow( samplerCube shadowMap, vec2 shadowMapSize, float shadowIntensity, float shadowBias, float shadowRadius, vec4 shadowCoord, float shadowCameraNear, float shadowCameraFar ) {
		float shadow = 1.0;
		vec3 lightToPosition = shadowCoord.xyz;
		vec3 absVec = abs( lightToPosition );
		float viewSpaceZ = max( max( absVec.x, absVec.y ), absVec.z );
		if ( viewSpaceZ - shadowCameraFar <= 0.0 && viewSpaceZ - shadowCameraNear >= 0.0 ) {
			float dp = ( shadowCameraFar * ( viewSpaceZ - shadowCameraNear ) ) / ( viewSpaceZ * ( shadowCameraFar - shadowCameraNear ) );
			dp += shadowBias;
			vec3 bd3D = normalize( lightToPosition );
			float depth = textureCube( shadowMap, bd3D ).r;
			#ifdef USE_REVERSED_DEPTH_BUFFER
				depth = 1.0 - depth;
			#endif
			shadow = step( dp, depth );
		}
		return mix( 1.0, shadow, shadowIntensity );
	}
	#endif
	#endif
#endif`,Ag=`#if NUM_SPOT_LIGHT_COORDS > 0
	uniform mat4 spotLightMatrix[ NUM_SPOT_LIGHT_COORDS ];
	varying vec4 vSpotLightCoord[ NUM_SPOT_LIGHT_COORDS ];
#endif
#ifdef USE_SHADOWMAP
	#if NUM_SUN_LIGHT_SHADOWS > 0
		varying vec4 vSunShadowWorldPosition;
		varying vec3 vSunShadowWorldNormal;
	#endif
	#if NUM_DIR_LIGHT_SHADOWS > 0
		uniform mat4 directionalShadowMatrix[ NUM_DIR_LIGHT_SHADOWS ];
		varying vec4 vDirectionalShadowCoord[ NUM_DIR_LIGHT_SHADOWS ];
		struct DirectionalLightShadow {
			float shadowIntensity;
			float shadowBias;
			float shadowNormalBias;
			float shadowRadius;
			vec2 shadowMapSize;
		};
		uniform DirectionalLightShadow directionalLightShadows[ NUM_DIR_LIGHT_SHADOWS ];
	#endif
	#if NUM_SPOT_LIGHT_SHADOWS > 0
		struct SpotLightShadow {
			float shadowIntensity;
			float shadowBias;
			float shadowNormalBias;
			float shadowRadius;
			vec2 shadowMapSize;
		};
		uniform SpotLightShadow spotLightShadows[ NUM_SPOT_LIGHT_SHADOWS ];
	#endif
	#if NUM_POINT_LIGHT_SHADOWS > 0
		uniform mat4 pointShadowMatrix[ NUM_POINT_LIGHT_SHADOWS ];
		varying vec4 vPointShadowCoord[ NUM_POINT_LIGHT_SHADOWS ];
		struct PointLightShadow {
			float shadowIntensity;
			float shadowBias;
			float shadowNormalBias;
			float shadowRadius;
			vec2 shadowMapSize;
			float shadowCameraNear;
			float shadowCameraFar;
		};
		uniform PointLightShadow pointLightShadows[ NUM_POINT_LIGHT_SHADOWS ];
	#endif
#endif`,Tg=`#if ( defined( USE_SHADOWMAP ) && ( NUM_DIR_LIGHT_SHADOWS > 0 || NUM_SUN_LIGHT_SHADOWS > 0 || NUM_POINT_LIGHT_SHADOWS > 0 ) ) || ( NUM_SPOT_LIGHT_COORDS > 0 )
	#ifdef HAS_NORMAL
		vec3 shadowWorldNormal = transformNormalByInverseViewMatrix( transformedNormal, viewMatrix );
	#else
		vec3 shadowWorldNormal = vec3( 0.0 );
	#endif
	vec4 shadowWorldPosition;
#endif
#if defined( USE_SHADOWMAP )
	#if NUM_SUN_LIGHT_SHADOWS > 0
		vSunShadowWorldPosition = vec4( worldPosition.xyz, - mvPosition.z );
		vSunShadowWorldNormal = shadowWorldNormal;
	#endif
	#if NUM_DIR_LIGHT_SHADOWS > 0
		#pragma unroll_loop_start
		for ( int i = 0; i < NUM_DIR_LIGHT_SHADOWS; i ++ ) {
			shadowWorldPosition = worldPosition + vec4( shadowWorldNormal * directionalLightShadows[ i ].shadowNormalBias, 0 );
			vDirectionalShadowCoord[ i ] = directionalShadowMatrix[ i ] * shadowWorldPosition;
		}
		#pragma unroll_loop_end
	#endif
	#if NUM_POINT_LIGHT_SHADOWS > 0
		#pragma unroll_loop_start
		for ( int i = 0; i < NUM_POINT_LIGHT_SHADOWS; i ++ ) {
			shadowWorldPosition = worldPosition + vec4( shadowWorldNormal * pointLightShadows[ i ].shadowNormalBias, 0 );
			vPointShadowCoord[ i ] = pointShadowMatrix[ i ] * shadowWorldPosition;
		}
		#pragma unroll_loop_end
	#endif
#endif
#if NUM_SPOT_LIGHT_COORDS > 0
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_SPOT_LIGHT_COORDS; i ++ ) {
		shadowWorldPosition = worldPosition;
		#if ( defined( USE_SHADOWMAP ) && UNROLLED_LOOP_INDEX < NUM_SPOT_LIGHT_SHADOWS )
			shadowWorldPosition.xyz += shadowWorldNormal * spotLightShadows[ i ].shadowNormalBias;
		#endif
		vSpotLightCoord[ i ] = spotLightMatrix[ i ] * shadowWorldPosition;
	}
	#pragma unroll_loop_end
#endif`,Cg=`float getShadowMask() {
	float shadow = 1.0;
	#ifdef USE_SHADOWMAP
	#if NUM_SUN_LIGHT_SHADOWS > 0
	SunLightShadow sunLight;
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_SUN_LIGHT_SHADOWS; i ++ ) {
		sunLight = sunLightShadows[ i ];
		shadow *= receiveShadow ? getSunShadow( sunShadowMap[ i ], sunLight, UNROLLED_LOOP_INDEX ) : 1.0;
	}
	#pragma unroll_loop_end
	#endif
	#if NUM_DIR_LIGHT_SHADOWS > 0
	DirectionalLightShadow directionalLight;
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_DIR_LIGHT_SHADOWS; i ++ ) {
		directionalLight = directionalLightShadows[ i ];
		shadow *= receiveShadow ? getShadow( directionalShadowMap[ i ], directionalLight.shadowMapSize, directionalLight.shadowIntensity, directionalLight.shadowBias, directionalLight.shadowRadius, vDirectionalShadowCoord[ i ] ) : 1.0;
	}
	#pragma unroll_loop_end
	#endif
	#if NUM_SPOT_LIGHT_SHADOWS > 0
	SpotLightShadow spotLight;
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_SPOT_LIGHT_SHADOWS; i ++ ) {
		spotLight = spotLightShadows[ i ];
		shadow *= receiveShadow ? getShadow( spotShadowMap[ i ], spotLight.shadowMapSize, spotLight.shadowIntensity, spotLight.shadowBias, spotLight.shadowRadius, vSpotLightCoord[ i ] ) : 1.0;
	}
	#pragma unroll_loop_end
	#endif
	#if NUM_POINT_LIGHT_SHADOWS > 0 && ( defined( SHADOWMAP_TYPE_PCF ) || defined( SHADOWMAP_TYPE_BASIC ) )
	PointLightShadow pointLight;
	#pragma unroll_loop_start
	for ( int i = 0; i < NUM_POINT_LIGHT_SHADOWS; i ++ ) {
		pointLight = pointLightShadows[ i ];
		shadow *= receiveShadow ? getPointShadow( pointShadowMap[ i ], pointLight.shadowMapSize, pointLight.shadowIntensity, pointLight.shadowBias, pointLight.shadowRadius, vPointShadowCoord[ i ], pointLight.shadowCameraNear, pointLight.shadowCameraFar ) : 1.0;
	}
	#pragma unroll_loop_end
	#endif
	#endif
	return shadow;
}`,Rg=`#ifdef USE_SKINNING
	mat4 boneMatX = getBoneMatrix( skinIndex.x );
	mat4 boneMatY = getBoneMatrix( skinIndex.y );
	mat4 boneMatZ = getBoneMatrix( skinIndex.z );
	mat4 boneMatW = getBoneMatrix( skinIndex.w );
#endif`,Pg=`#ifdef USE_SKINNING
	uniform mat4 bindMatrix;
	uniform mat4 bindMatrixInverse;
	uniform highp sampler2D boneTexture;
	mat4 getBoneMatrix( const in float i ) {
		int size = textureSize( boneTexture, 0 ).x;
		int j = int( i ) * 4;
		int x = j % size;
		int y = j / size;
		vec4 v1 = texelFetch( boneTexture, ivec2( x, y ), 0 );
		vec4 v2 = texelFetch( boneTexture, ivec2( x + 1, y ), 0 );
		vec4 v3 = texelFetch( boneTexture, ivec2( x + 2, y ), 0 );
		vec4 v4 = texelFetch( boneTexture, ivec2( x + 3, y ), 0 );
		return mat4( v1, v2, v3, v4 );
	}
#endif`,Ig=`#ifdef USE_SKINNING
	vec4 skinVertex = bindMatrix * vec4( transformed, 1.0 );
	vec4 skinned = vec4( 0.0 );
	skinned += boneMatX * skinVertex * skinWeight.x;
	skinned += boneMatY * skinVertex * skinWeight.y;
	skinned += boneMatZ * skinVertex * skinWeight.z;
	skinned += boneMatW * skinVertex * skinWeight.w;
	transformed = ( bindMatrixInverse * skinned ).xyz;
#endif`,Lg=`#ifdef USE_SKINNING
	mat4 skinMatrix = mat4( 0.0 );
	skinMatrix += skinWeight.x * boneMatX;
	skinMatrix += skinWeight.y * boneMatY;
	skinMatrix += skinWeight.z * boneMatZ;
	skinMatrix += skinWeight.w * boneMatW;
	skinMatrix = bindMatrixInverse * skinMatrix * bindMatrix;
	objectNormal = vec4( skinMatrix * vec4( objectNormal, 0.0 ) ).xyz;
	#ifdef USE_TANGENT
		objectTangent = vec4( skinMatrix * vec4( objectTangent, 0.0 ) ).xyz;
	#endif
#endif`,Dg=`float specularStrength;
#ifdef USE_SPECULARMAP
	vec4 texelSpecular = texture2D( specularMap, vSpecularMapUv );
	specularStrength = texelSpecular.r;
#else
	specularStrength = 1.0;
#endif`,Ng=`#ifdef USE_SPECULARMAP
	uniform sampler2D specularMap;
#endif`,Ug=`#if defined( TONE_MAPPING )
	gl_FragColor.rgb = toneMapping( gl_FragColor.rgb );
#endif`,Fg=`#ifndef saturate
#define saturate( a ) clamp( a, 0.0, 1.0 )
#endif
uniform float toneMappingExposure;
vec3 LinearToneMapping( vec3 color ) {
	return saturate( toneMappingExposure * color );
}
vec3 ReinhardToneMapping( vec3 color ) {
	color *= toneMappingExposure;
	return saturate( color / ( vec3( 1.0 ) + color ) );
}
vec3 CineonToneMapping( vec3 color ) {
	color *= toneMappingExposure;
	color = max( vec3( 0.0 ), color - 0.004 );
	return pow( ( color * ( 6.2 * color + 0.5 ) ) / ( color * ( 6.2 * color + 1.7 ) + 0.06 ), vec3( 2.2 ) );
}
vec3 RRTAndODTFit( vec3 v ) {
	vec3 a = v * ( v + 0.0245786 ) - 0.000090537;
	vec3 b = v * ( 0.983729 * v + 0.4329510 ) + 0.238081;
	return a / b;
}
vec3 ACESFilmicToneMapping( vec3 color ) {
	const mat3 ACESInputMat = mat3(
		vec3( 0.59719, 0.07600, 0.02840 ),		vec3( 0.35458, 0.90834, 0.13383 ),
		vec3( 0.04823, 0.01566, 0.83777 )
	);
	const mat3 ACESOutputMat = mat3(
		vec3(  1.60475, -0.10208, -0.00327 ),		vec3( -0.53108,  1.10813, -0.07276 ),
		vec3( -0.07367, -0.00605,  1.07602 )
	);
	color *= toneMappingExposure / 0.6;
	color = ACESInputMat * color;
	color = RRTAndODTFit( color );
	color = ACESOutputMat * color;
	return saturate( color );
}
const mat3 LINEAR_REC2020_TO_LINEAR_SRGB = mat3(
	vec3( 1.6605, - 0.1246, - 0.0182 ),
	vec3( - 0.5876, 1.1329, - 0.1006 ),
	vec3( - 0.0728, - 0.0083, 1.1187 )
);
const mat3 LINEAR_SRGB_TO_LINEAR_REC2020 = mat3(
	vec3( 0.6274, 0.0691, 0.0164 ),
	vec3( 0.3293, 0.9195, 0.0880 ),
	vec3( 0.0433, 0.0113, 0.8956 )
);
vec3 agxDefaultContrastApprox( vec3 x ) {
	vec3 x2 = x * x;
	vec3 x4 = x2 * x2;
	return + 15.5 * x4 * x2
		- 40.14 * x4 * x
		+ 31.96 * x4
		- 6.868 * x2 * x
		+ 0.4298 * x2
		+ 0.1191 * x
		- 0.00232;
}
vec3 AgXToneMapping( vec3 color ) {
	const mat3 AgXInsetMatrix = mat3(
		vec3( 0.856627153315983, 0.137318972929847, 0.11189821299995 ),
		vec3( 0.0951212405381588, 0.761241990602591, 0.0767994186031903 ),
		vec3( 0.0482516061458583, 0.101439036467562, 0.811302368396859 )
	);
	const mat3 AgXOutsetMatrix = mat3(
		vec3( 1.1271005818144368, - 0.1413297634984383, - 0.14132976349843826 ),
		vec3( - 0.11060664309660323, 1.157823702216272, - 0.11060664309660294 ),
		vec3( - 0.016493938717834573, - 0.016493938717834257, 1.2519364065950405 )
	);
	const float AgxMinEv = - 12.47393;	const float AgxMaxEv = 4.026069;
	color *= toneMappingExposure;
	color = LINEAR_SRGB_TO_LINEAR_REC2020 * color;
	color = AgXInsetMatrix * color;
	color = max( color, 1e-10 );	color = log2( color );
	color = ( color - AgxMinEv ) / ( AgxMaxEv - AgxMinEv );
	color = clamp( color, 0.0, 1.0 );
	color = agxDefaultContrastApprox( color );
	color = AgXOutsetMatrix * color;
	color = pow( max( vec3( 0.0 ), color ), vec3( 2.2 ) );
	color = LINEAR_REC2020_TO_LINEAR_SRGB * color;
	color = clamp( color, 0.0, 1.0 );
	return color;
}
vec3 NeutralToneMapping( vec3 color ) {
	const float StartCompression = 0.8 - 0.04;
	const float Desaturation = 0.15;
	color *= toneMappingExposure;
	float x = min( color.r, min( color.g, color.b ) );
	float offset = x < 0.08 ? x - 6.25 * x * x : 0.04;
	color -= offset;
	float peak = max( color.r, max( color.g, color.b ) );
	if ( peak < StartCompression ) return color;
	float d = 1. - StartCompression;
	float newPeak = 1. - d * d / ( peak + d - StartCompression );
	color *= newPeak / peak;
	float g = 1. - 1. / ( Desaturation * ( peak - newPeak ) + 1. );
	return mix( color, vec3( newPeak ), g );
}
vec3 CustomToneMapping( vec3 color ) { return color; }`,Og=`#ifdef USE_TRANSMISSION
	material.transmission = transmission;
	material.transmissionAlpha = 1.0;
	material.thickness = thickness;
	material.attenuationDistance = attenuationDistance;
	material.attenuationColor = attenuationColor;
	#ifdef USE_TRANSMISSIONMAP
		material.transmission *= texture2D( transmissionMap, vTransmissionMapUv ).r;
	#endif
	#ifdef USE_THICKNESSMAP
		material.thickness *= texture2D( thicknessMap, vThicknessMapUv ).g;
	#endif
	vec3 pos = vWorldPosition;
	vec3 v = normalize( cameraPosition - pos );
	vec3 n = transformNormalByInverseViewMatrix( normal, viewMatrix );
	vec4 transmitted = getIBLVolumeRefraction(
		n, v, material.roughness, material.diffuseContribution, material.specularColorBlended, material.specularF90,
		pos, modelMatrix, viewMatrix, projectionMatrix, material.dispersion, material.ior, material.thickness,
		material.attenuationColor, material.attenuationDistance );
	material.transmissionAlpha = mix( material.transmissionAlpha, transmitted.a, material.transmission );
	totalDiffuse = mix( totalDiffuse, transmitted.rgb, material.transmission );
#endif`,Bg=`#ifdef USE_TRANSMISSION
	uniform float transmission;
	uniform float thickness;
	uniform float attenuationDistance;
	uniform vec3 attenuationColor;
	#ifdef USE_TRANSMISSIONMAP
		uniform sampler2D transmissionMap;
	#endif
	#ifdef USE_THICKNESSMAP
		uniform sampler2D thicknessMap;
	#endif
	uniform vec2 transmissionSamplerSize;
	uniform sampler2D transmissionSamplerMap;
	uniform mat4 modelMatrix;
	uniform mat4 projectionMatrix;
	varying vec3 vWorldPosition;
	float w0( float a ) {
		return ( 1.0 / 6.0 ) * ( a * ( a * ( - a + 3.0 ) - 3.0 ) + 1.0 );
	}
	float w1( float a ) {
		return ( 1.0 / 6.0 ) * ( a *  a * ( 3.0 * a - 6.0 ) + 4.0 );
	}
	float w2( float a ){
		return ( 1.0 / 6.0 ) * ( a * ( a * ( - 3.0 * a + 3.0 ) + 3.0 ) + 1.0 );
	}
	float w3( float a ) {
		return ( 1.0 / 6.0 ) * ( a * a * a );
	}
	float g0( float a ) {
		return w0( a ) + w1( a );
	}
	float g1( float a ) {
		return w2( a ) + w3( a );
	}
	float h0( float a ) {
		return - 1.0 + w1( a ) / ( w0( a ) + w1( a ) );
	}
	float h1( float a ) {
		return 1.0 + w3( a ) / ( w2( a ) + w3( a ) );
	}
	vec4 bicubic( sampler2D tex, vec2 uv, vec4 texelSize, float lod ) {
		uv = uv * texelSize.zw + 0.5;
		vec2 iuv = floor( uv );
		vec2 fuv = fract( uv );
		float g0x = g0( fuv.x );
		float g1x = g1( fuv.x );
		float h0x = h0( fuv.x );
		float h1x = h1( fuv.x );
		float h0y = h0( fuv.y );
		float h1y = h1( fuv.y );
		vec2 p0 = ( vec2( iuv.x + h0x, iuv.y + h0y ) - 0.5 ) * texelSize.xy;
		vec2 p1 = ( vec2( iuv.x + h1x, iuv.y + h0y ) - 0.5 ) * texelSize.xy;
		vec2 p2 = ( vec2( iuv.x + h0x, iuv.y + h1y ) - 0.5 ) * texelSize.xy;
		vec2 p3 = ( vec2( iuv.x + h1x, iuv.y + h1y ) - 0.5 ) * texelSize.xy;
		return g0( fuv.y ) * ( g0x * textureLod( tex, p0, lod ) + g1x * textureLod( tex, p1, lod ) ) +
			g1( fuv.y ) * ( g0x * textureLod( tex, p2, lod ) + g1x * textureLod( tex, p3, lod ) );
	}
	vec4 textureBicubic( sampler2D sampler, vec2 uv, float lod ) {
		vec2 fLodSize = vec2( textureSize( sampler, int( lod ) ) );
		vec2 cLodSize = vec2( textureSize( sampler, int( lod + 1.0 ) ) );
		vec2 fLodSizeInv = 1.0 / fLodSize;
		vec2 cLodSizeInv = 1.0 / cLodSize;
		vec4 fSample = bicubic( sampler, uv, vec4( fLodSizeInv, fLodSize ), floor( lod ) );
		vec4 cSample = bicubic( sampler, uv, vec4( cLodSizeInv, cLodSize ), ceil( lod ) );
		return mix( fSample, cSample, fract( lod ) );
	}
	vec3 getVolumeTransmissionRay( const in vec3 n, const in vec3 v, const in float thickness, const in float ior, const in mat4 modelMatrix ) {
		vec3 refractionVector = refract( - v, normalize( n ), 1.0 / ior );
		vec3 modelScale;
		modelScale.x = length( vec3( modelMatrix[ 0 ].xyz ) );
		modelScale.y = length( vec3( modelMatrix[ 1 ].xyz ) );
		modelScale.z = length( vec3( modelMatrix[ 2 ].xyz ) );
		return normalize( refractionVector ) * thickness * modelScale;
	}
	float applyIorToRoughness( const in float roughness, const in float ior ) {
		return roughness * clamp( ior * 2.0 - 2.0, 0.0, 1.0 );
	}
	vec4 getTransmissionSample( const in vec2 fragCoord, const in float roughness, const in float ior ) {
		float lod = log2( transmissionSamplerSize.x ) * applyIorToRoughness( roughness, ior );
		return textureBicubic( transmissionSamplerMap, fragCoord.xy, lod );
	}
	vec3 volumeAttenuation( const in float transmissionDistance, const in vec3 attenuationColor, const in float attenuationDistance ) {
		if ( isinf( attenuationDistance ) ) {
			return vec3( 1.0 );
		} else {
			vec3 attenuationCoefficient = -log( attenuationColor ) / attenuationDistance;
			vec3 transmittance = exp( - attenuationCoefficient * transmissionDistance );			return transmittance;
		}
	}
	vec4 getIBLVolumeRefraction( const in vec3 n, const in vec3 v, const in float roughness, const in vec3 diffuseColor,
		const in vec3 specularColor, const in float specularF90, const in vec3 position, const in mat4 modelMatrix,
		const in mat4 viewMatrix, const in mat4 projMatrix, const in float dispersion, const in float ior, const in float thickness,
		const in vec3 attenuationColor, const in float attenuationDistance ) {
		vec4 transmittedLight;
		vec3 transmittance;
		#ifdef USE_DISPERSION
			float halfSpread = ( ior - 1.0 ) * 0.025 * dispersion;
			vec3 iors = vec3( ior - halfSpread, ior, ior + halfSpread );
			for ( int i = 0; i < 3; i ++ ) {
				vec3 transmissionRay = getVolumeTransmissionRay( n, v, thickness, iors[ i ], modelMatrix );
				vec3 refractedRayExit = position + transmissionRay;
				vec4 ndcPos = projMatrix * viewMatrix * vec4( refractedRayExit, 1.0 );
				vec2 refractionCoords = ndcPos.xy / ndcPos.w;
				refractionCoords += 1.0;
				refractionCoords /= 2.0;
				vec4 transmissionSample = getTransmissionSample( refractionCoords, roughness, iors[ i ] );
				transmittedLight[ i ] = transmissionSample[ i ];
				transmittedLight.a += transmissionSample.a;
				transmittance[ i ] = diffuseColor[ i ] * volumeAttenuation( length( transmissionRay ), attenuationColor, attenuationDistance )[ i ];
			}
			transmittedLight.a /= 3.0;
		#else
			vec3 transmissionRay = getVolumeTransmissionRay( n, v, thickness, ior, modelMatrix );
			vec3 refractedRayExit = position + transmissionRay;
			vec4 ndcPos = projMatrix * viewMatrix * vec4( refractedRayExit, 1.0 );
			vec2 refractionCoords = ndcPos.xy / ndcPos.w;
			refractionCoords += 1.0;
			refractionCoords /= 2.0;
			transmittedLight = getTransmissionSample( refractionCoords, roughness, ior );
			transmittance = diffuseColor * volumeAttenuation( length( transmissionRay ), attenuationColor, attenuationDistance );
		#endif
		vec3 attenuatedColor = transmittance * transmittedLight.rgb;
		vec3 F = EnvironmentBRDF( n, v, specularColor, specularF90, roughness );
		float transmittanceFactor = ( transmittance.r + transmittance.g + transmittance.b ) / 3.0;
		return vec4( ( 1.0 - F ) * attenuatedColor, 1.0 - ( 1.0 - transmittedLight.a ) * transmittanceFactor );
	}
#endif`,kg=`#if defined( USE_UV ) || defined( USE_ANISOTROPY )
	varying vec2 vUv;
#endif
#ifdef USE_MAP
	varying vec2 vMapUv;
#endif
#ifdef USE_ALPHAMAP
	varying vec2 vAlphaMapUv;
#endif
#ifdef USE_LIGHTMAP
	varying vec2 vLightMapUv;
#endif
#ifdef USE_AOMAP
	varying vec2 vAoMapUv;
#endif
#ifdef USE_BUMPMAP
	varying vec2 vBumpMapUv;
#endif
#ifdef USE_NORMALMAP
	varying vec2 vNormalMapUv;
#endif
#ifdef USE_EMISSIVEMAP
	varying vec2 vEmissiveMapUv;
#endif
#ifdef USE_METALNESSMAP
	varying vec2 vMetalnessMapUv;
#endif
#ifdef USE_ROUGHNESSMAP
	varying vec2 vRoughnessMapUv;
#endif
#ifdef USE_DIFFUSE_ROUGHNESSMAP
	varying vec2 vDiffuseRoughnessMapUv;
#endif
#ifdef USE_ANISOTROPYMAP
	varying vec2 vAnisotropyMapUv;
#endif
#ifdef USE_CLEARCOATMAP
	varying vec2 vClearcoatMapUv;
#endif
#ifdef USE_CLEARCOAT_NORMALMAP
	varying vec2 vClearcoatNormalMapUv;
#endif
#ifdef USE_CLEARCOAT_ROUGHNESSMAP
	varying vec2 vClearcoatRoughnessMapUv;
#endif
#ifdef USE_IRIDESCENCEMAP
	varying vec2 vIridescenceMapUv;
#endif
#ifdef USE_IRIDESCENCE_THICKNESSMAP
	varying vec2 vIridescenceThicknessMapUv;
#endif
#ifdef USE_SHEEN_COLORMAP
	varying vec2 vSheenColorMapUv;
#endif
#ifdef USE_SHEEN_ROUGHNESSMAP
	varying vec2 vSheenRoughnessMapUv;
#endif
#ifdef USE_SPECULARMAP
	varying vec2 vSpecularMapUv;
#endif
#ifdef USE_SPECULAR_COLORMAP
	varying vec2 vSpecularColorMapUv;
#endif
#ifdef USE_SPECULAR_INTENSITYMAP
	varying vec2 vSpecularIntensityMapUv;
#endif
#ifdef USE_TRANSMISSIONMAP
	uniform mat3 transmissionMapTransform;
	varying vec2 vTransmissionMapUv;
#endif
#ifdef USE_THICKNESSMAP
	uniform mat3 thicknessMapTransform;
	varying vec2 vThicknessMapUv;
#endif`,zg=`#if defined( USE_UV ) || defined( USE_ANISOTROPY )
	varying vec2 vUv;
#endif
#ifdef USE_MAP
	uniform mat3 mapTransform;
	varying vec2 vMapUv;
#endif
#ifdef USE_ALPHAMAP
	uniform mat3 alphaMapTransform;
	varying vec2 vAlphaMapUv;
#endif
#ifdef USE_LIGHTMAP
	uniform mat3 lightMapTransform;
	varying vec2 vLightMapUv;
#endif
#ifdef USE_AOMAP
	uniform mat3 aoMapTransform;
	varying vec2 vAoMapUv;
#endif
#ifdef USE_BUMPMAP
	uniform mat3 bumpMapTransform;
	varying vec2 vBumpMapUv;
#endif
#ifdef USE_NORMALMAP
	uniform mat3 normalMapTransform;
	varying vec2 vNormalMapUv;
#endif
#ifdef USE_DISPLACEMENTMAP
	uniform mat3 displacementMapTransform;
	varying vec2 vDisplacementMapUv;
#endif
#ifdef USE_EMISSIVEMAP
	uniform mat3 emissiveMapTransform;
	varying vec2 vEmissiveMapUv;
#endif
#ifdef USE_METALNESSMAP
	uniform mat3 metalnessMapTransform;
	varying vec2 vMetalnessMapUv;
#endif
#ifdef USE_ROUGHNESSMAP
	uniform mat3 roughnessMapTransform;
	varying vec2 vRoughnessMapUv;
#endif
#ifdef USE_DIFFUSE_ROUGHNESSMAP
	uniform mat3 diffuseRoughnessMapTransform;
	varying vec2 vDiffuseRoughnessMapUv;
#endif
#ifdef USE_ANISOTROPYMAP
	uniform mat3 anisotropyMapTransform;
	varying vec2 vAnisotropyMapUv;
#endif
#ifdef USE_CLEARCOATMAP
	uniform mat3 clearcoatMapTransform;
	varying vec2 vClearcoatMapUv;
#endif
#ifdef USE_CLEARCOAT_NORMALMAP
	uniform mat3 clearcoatNormalMapTransform;
	varying vec2 vClearcoatNormalMapUv;
#endif
#ifdef USE_CLEARCOAT_ROUGHNESSMAP
	uniform mat3 clearcoatRoughnessMapTransform;
	varying vec2 vClearcoatRoughnessMapUv;
#endif
#ifdef USE_SHEEN_COLORMAP
	uniform mat3 sheenColorMapTransform;
	varying vec2 vSheenColorMapUv;
#endif
#ifdef USE_SHEEN_ROUGHNESSMAP
	uniform mat3 sheenRoughnessMapTransform;
	varying vec2 vSheenRoughnessMapUv;
#endif
#ifdef USE_IRIDESCENCEMAP
	uniform mat3 iridescenceMapTransform;
	varying vec2 vIridescenceMapUv;
#endif
#ifdef USE_IRIDESCENCE_THICKNESSMAP
	uniform mat3 iridescenceThicknessMapTransform;
	varying vec2 vIridescenceThicknessMapUv;
#endif
#ifdef USE_SPECULARMAP
	uniform mat3 specularMapTransform;
	varying vec2 vSpecularMapUv;
#endif
#ifdef USE_SPECULAR_COLORMAP
	uniform mat3 specularColorMapTransform;
	varying vec2 vSpecularColorMapUv;
#endif
#ifdef USE_SPECULAR_INTENSITYMAP
	uniform mat3 specularIntensityMapTransform;
	varying vec2 vSpecularIntensityMapUv;
#endif
#ifdef USE_TRANSMISSIONMAP
	uniform mat3 transmissionMapTransform;
	varying vec2 vTransmissionMapUv;
#endif
#ifdef USE_THICKNESSMAP
	uniform mat3 thicknessMapTransform;
	varying vec2 vThicknessMapUv;
#endif`,Vg=`#if defined( USE_UV ) || defined( USE_ANISOTROPY )
	vUv = vec3( uv, 1 ).xy;
#endif
#ifdef USE_MAP
	vMapUv = ( mapTransform * vec3( MAP_UV, 1 ) ).xy;
#endif
#ifdef USE_ALPHAMAP
	vAlphaMapUv = ( alphaMapTransform * vec3( ALPHAMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_LIGHTMAP
	vLightMapUv = ( lightMapTransform * vec3( LIGHTMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_AOMAP
	vAoMapUv = ( aoMapTransform * vec3( AOMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_BUMPMAP
	vBumpMapUv = ( bumpMapTransform * vec3( BUMPMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_NORMALMAP
	vNormalMapUv = ( normalMapTransform * vec3( NORMALMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_DISPLACEMENTMAP
	vDisplacementMapUv = ( displacementMapTransform * vec3( DISPLACEMENTMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_EMISSIVEMAP
	vEmissiveMapUv = ( emissiveMapTransform * vec3( EMISSIVEMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_METALNESSMAP
	vMetalnessMapUv = ( metalnessMapTransform * vec3( METALNESSMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_ROUGHNESSMAP
	vRoughnessMapUv = ( roughnessMapTransform * vec3( ROUGHNESSMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_DIFFUSE_ROUGHNESSMAP
	vDiffuseRoughnessMapUv = ( diffuseRoughnessMapTransform * vec3( DIFFUSE_ROUGHNESSMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_ANISOTROPYMAP
	vAnisotropyMapUv = ( anisotropyMapTransform * vec3( ANISOTROPYMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_CLEARCOATMAP
	vClearcoatMapUv = ( clearcoatMapTransform * vec3( CLEARCOATMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_CLEARCOAT_NORMALMAP
	vClearcoatNormalMapUv = ( clearcoatNormalMapTransform * vec3( CLEARCOAT_NORMALMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_CLEARCOAT_ROUGHNESSMAP
	vClearcoatRoughnessMapUv = ( clearcoatRoughnessMapTransform * vec3( CLEARCOAT_ROUGHNESSMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_IRIDESCENCEMAP
	vIridescenceMapUv = ( iridescenceMapTransform * vec3( IRIDESCENCEMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_IRIDESCENCE_THICKNESSMAP
	vIridescenceThicknessMapUv = ( iridescenceThicknessMapTransform * vec3( IRIDESCENCE_THICKNESSMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_SHEEN_COLORMAP
	vSheenColorMapUv = ( sheenColorMapTransform * vec3( SHEEN_COLORMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_SHEEN_ROUGHNESSMAP
	vSheenRoughnessMapUv = ( sheenRoughnessMapTransform * vec3( SHEEN_ROUGHNESSMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_SPECULARMAP
	vSpecularMapUv = ( specularMapTransform * vec3( SPECULARMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_SPECULAR_COLORMAP
	vSpecularColorMapUv = ( specularColorMapTransform * vec3( SPECULAR_COLORMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_SPECULAR_INTENSITYMAP
	vSpecularIntensityMapUv = ( specularIntensityMapTransform * vec3( SPECULAR_INTENSITYMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_TRANSMISSIONMAP
	vTransmissionMapUv = ( transmissionMapTransform * vec3( TRANSMISSIONMAP_UV, 1 ) ).xy;
#endif
#ifdef USE_THICKNESSMAP
	vThicknessMapUv = ( thicknessMapTransform * vec3( THICKNESSMAP_UV, 1 ) ).xy;
#endif`,Hg=`#if defined( USE_ENVMAP ) || defined( DISTANCE ) || defined ( USE_SHADOWMAP ) || defined ( USE_TRANSMISSION ) || NUM_SPOT_LIGHT_COORDS > 0
	vec4 worldPosition = vec4( transformed, 1.0 );
	#ifdef USE_BATCHING
		worldPosition = batchingMatrix * worldPosition;
	#endif
	#ifdef USE_INSTANCING
		worldPosition = instanceMatrix * worldPosition;
	#endif
	worldPosition = modelMatrix * worldPosition;
#endif`,Gg=`varying vec2 vUv;
uniform mat3 uvTransform;
void main() {
	vUv = ( uvTransform * vec3( uv, 1 ) ).xy;
	gl_Position = vec4( position.xy, 1.0, 1.0 );
}`,Wg=`uniform sampler2D t2D;
uniform float backgroundIntensity;
varying vec2 vUv;
void main() {
	vec4 texColor = texture2D( t2D, vUv );
	#ifdef DECODE_VIDEO_TEXTURE
		texColor = vec4( mix( pow( texColor.rgb * 0.9478672986 + vec3( 0.0521327014 ), vec3( 2.4 ) ), texColor.rgb * 0.0773993808, vec3( lessThanEqual( texColor.rgb, vec3( 0.04045 ) ) ) ), texColor.w );
	#endif
	texColor.rgb *= backgroundIntensity;
	gl_FragColor = texColor;
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
}`,$g=`varying vec3 vWorldDirection;
#include <common>
void main() {
	vWorldDirection = transformDirection( position, modelMatrix );
	#include <begin_vertex>
	#include <project_vertex>
	gl_Position.z = gl_Position.w;
}`,Xg=`uniform float backgroundBlurriness;
uniform float backgroundIntensity;
uniform mat3 backgroundRotation;
varying vec3 vWorldDirection;
#include <envmap_common_pars_fragment>
void main() {
	#ifdef ENVMAP_TYPE_PMREM
		vec4 texColor = textureLod( envMap, backgroundRotation * vWorldDirection, roughnessToMip( backgroundBlurriness ) );
	#else
		vec4 texColor = textureCube( envMap, backgroundRotation * vWorldDirection );
	#endif
	texColor.rgb *= backgroundIntensity;
	gl_FragColor = texColor;
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
}`,qg=`varying vec3 vWorldDirection;
#include <common>
void main() {
	vWorldDirection = transformDirection( position, modelMatrix );
	#include <begin_vertex>
	#include <project_vertex>
	gl_Position.z = gl_Position.w;
}`,Yg=`uniform samplerCube tCube;
uniform float tFlip;
uniform float opacity;
varying vec3 vWorldDirection;
void main() {
	vec4 texColor = textureCube( tCube, vec3( tFlip * vWorldDirection.x, vWorldDirection.yz ) );
	gl_FragColor = texColor;
	gl_FragColor.a *= opacity;
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
}`,Zg=`#include <common>
#include <batching_pars_vertex>
#include <uv_pars_vertex>
#include <displacementmap_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
varying vec2 vHighPrecisionZW;
void main() {
	#include <uv_vertex>
	#include <batching_vertex>
	#include <skinbase_vertex>
	#include <morphinstance_vertex>
	#ifdef USE_DISPLACEMENTMAP
		#include <beginnormal_vertex>
		#include <morphnormal_vertex>
		#include <skinnormal_vertex>
	#endif
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <displacementmap_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	vHighPrecisionZW = gl_Position.zw;
}`,Jg=`#if DEPTH_PACKING == 3200
	uniform float opacity;
#endif
#include <common>
#include <packing>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <alphamap_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
varying vec2 vHighPrecisionZW;
void main() {
	vec4 diffuseColor = vec4( 1.0 );
	#include <clipping_planes_fragment>
	#if DEPTH_PACKING == 3200
		diffuseColor.a = opacity;
	#endif
	#include <map_fragment>
	#include <alphamap_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	#include <logdepthbuf_fragment>
	#ifdef USE_REVERSED_DEPTH_BUFFER
		float fragCoordZ = vHighPrecisionZW[ 0 ] / vHighPrecisionZW[ 1 ];
	#else
		float fragCoordZ = 0.5 * vHighPrecisionZW[ 0 ] / vHighPrecisionZW[ 1 ] + 0.5;
	#endif
	#if DEPTH_PACKING == 3200
		gl_FragColor = vec4( vec3( 1.0 - fragCoordZ ), opacity );
	#elif DEPTH_PACKING == 3201
		gl_FragColor = packDepthToRGBA( fragCoordZ );
	#elif DEPTH_PACKING == 3202
		gl_FragColor = vec4( packDepthToRGB( fragCoordZ ), 1.0 );
	#elif DEPTH_PACKING == 3203
		gl_FragColor = vec4( packDepthToRG( fragCoordZ ), 0.0, 1.0 );
	#endif
}`,jg=`#define DISTANCE
varying vec3 vWorldPosition;
#include <common>
#include <batching_pars_vertex>
#include <uv_pars_vertex>
#include <displacementmap_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	#include <uv_vertex>
	#include <batching_vertex>
	#include <skinbase_vertex>
	#include <morphinstance_vertex>
	#ifdef USE_DISPLACEMENTMAP
		#include <beginnormal_vertex>
		#include <morphnormal_vertex>
		#include <skinnormal_vertex>
	#endif
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <displacementmap_vertex>
	#include <project_vertex>
	#include <worldpos_vertex>
	#include <clipping_planes_vertex>
	vWorldPosition = worldPosition.xyz;
}`,Kg=`#define DISTANCE
uniform vec3 referencePosition;
uniform float nearDistance;
uniform float farDistance;
varying vec3 vWorldPosition;
#include <common>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <alphamap_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( 1.0 );
	#include <clipping_planes_fragment>
	#include <map_fragment>
	#include <alphamap_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	float dist = length( vWorldPosition - referencePosition );
	dist = ( dist - nearDistance ) / ( farDistance - nearDistance );
	dist = saturate( dist );
	gl_FragColor = vec4( dist, 0.0, 0.0, 1.0 );
}`,Qg=`varying vec3 vWorldDirection;
#include <common>
void main() {
	vWorldDirection = transformDirection( position, modelMatrix );
	#include <begin_vertex>
	#include <project_vertex>
}`,t0=`uniform sampler2D tEquirect;
varying vec3 vWorldDirection;
#include <common>
void main() {
	vec3 direction = normalize( vWorldDirection );
	vec2 sampleUV = equirectUv( direction );
	gl_FragColor = texture2D( tEquirect, sampleUV );
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
}`,e0=`uniform float scale;
attribute float lineDistance;
varying float vLineDistance;
#include <common>
#include <uv_pars_vertex>
#include <color_pars_vertex>
#include <fog_pars_vertex>
#include <morphtarget_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	vLineDistance = scale * lineDistance;
	#include <uv_vertex>
	#include <color_vertex>
	#include <morphinstance_vertex>
	#include <morphcolor_vertex>
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	#include <fog_vertex>
}`,n0=`uniform vec3 diffuse;
uniform float opacity;
uniform float dashSize;
uniform float totalSize;
varying float vLineDistance;
#include <common>
#include <color_pars_fragment>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <fog_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( diffuse, opacity );
	#include <clipping_planes_fragment>
	if ( mod( vLineDistance, totalSize ) > dashSize ) {
		discard;
	}
	vec3 outgoingLight = vec3( 0.0 );
	#include <logdepthbuf_fragment>
	#include <map_fragment>
	#include <color_fragment>
	outgoingLight = diffuseColor.rgb;
	#include <opaque_fragment>
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
	#include <premultiplied_alpha_fragment>
}`,i0=`#include <common>
#include <batching_pars_vertex>
#include <uv_pars_vertex>
#include <envmap_pars_vertex>
#include <color_pars_vertex>
#include <fog_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	#include <uv_vertex>
	#include <color_vertex>
	#include <morphinstance_vertex>
	#include <morphcolor_vertex>
	#include <batching_vertex>
	#if defined ( USE_ENVMAP ) || defined ( USE_SKINNING )
		#include <beginnormal_vertex>
		#include <morphnormal_vertex>
		#include <skinbase_vertex>
		#include <skinnormal_vertex>
		#include <defaultnormal_vertex>
	#endif
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	#include <worldpos_vertex>
	#include <envmap_vertex>
	#include <fog_vertex>
}`,s0=`uniform vec3 diffuse;
uniform float opacity;
#ifndef FLAT_SHADED
	varying vec3 vNormal;
#endif
#include <common>
#include <dithering_pars_fragment>
#include <color_pars_fragment>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <alphamap_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <aomap_pars_fragment>
#include <lightmap_pars_fragment>
#include <envmap_common_pars_fragment>
#include <envmap_pars_fragment>
#include <fog_pars_fragment>
#include <specularmap_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( diffuse, opacity );
	#include <clipping_planes_fragment>
	#include <logdepthbuf_fragment>
	#include <map_fragment>
	#include <color_fragment>
	#include <alphamap_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	#include <specularmap_fragment>
	ReflectedLight reflectedLight = ReflectedLight( vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ) );
	#ifdef USE_LIGHTMAP
		vec4 lightMapTexel = texture2D( lightMap, vLightMapUv );
		reflectedLight.indirectDiffuse += lightMapTexel.rgb * lightMapIntensity * RECIPROCAL_PI;
	#else
		reflectedLight.indirectDiffuse += vec3( 1.0 );
	#endif
	#include <aomap_fragment>
	reflectedLight.indirectDiffuse *= diffuseColor.rgb;
	vec3 outgoingLight = reflectedLight.indirectDiffuse;
	#include <envmap_fragment>
	#include <opaque_fragment>
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
	#include <premultiplied_alpha_fragment>
	#include <dithering_fragment>
}`,r0=`#define LAMBERT
varying vec3 vViewPosition;
#include <common>
#include <batching_pars_vertex>
#include <uv_pars_vertex>
#include <displacementmap_pars_vertex>
#include <envmap_pars_vertex>
#include <color_pars_vertex>
#include <fog_pars_vertex>
#include <normal_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <shadowmap_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	#include <uv_vertex>
	#include <color_vertex>
	#include <morphinstance_vertex>
	#include <morphcolor_vertex>
	#include <batching_vertex>
	#include <beginnormal_vertex>
	#include <morphnormal_vertex>
	#include <skinbase_vertex>
	#include <skinnormal_vertex>
	#include <defaultnormal_vertex>
	#include <normal_vertex>
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <displacementmap_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	vViewPosition = - mvPosition.xyz;
	#include <worldpos_vertex>
	#include <envmap_vertex>
	#include <shadowmap_vertex>
	#include <fog_vertex>
}`,a0=`#define LAMBERT
uniform vec3 diffuse;
uniform vec3 emissive;
uniform float opacity;
#include <common>
#include <dithering_pars_fragment>
#include <color_pars_fragment>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <alphamap_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <aomap_pars_fragment>
#include <lightmap_pars_fragment>
#include <emissivemap_pars_fragment>
#include <envmap_common_pars_fragment>
#include <envmap_pars_fragment>
#include <envmap_physical_pars_fragment>
#include <fog_pars_fragment>
#include <bsdfs>
#include <lights_pars_begin>
#include <normal_pars_fragment>
#include <lights_lambert_pars_fragment>
#include <shadowmap_pars_fragment>
#include <bumpmap_pars_fragment>
#include <normalmap_pars_fragment>
#include <specularmap_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( diffuse, opacity );
	#include <clipping_planes_fragment>
	ReflectedLight reflectedLight = ReflectedLight( vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ) );
	vec3 totalEmissiveRadiance = emissive;
	#include <logdepthbuf_fragment>
	#include <map_fragment>
	#include <color_fragment>
	#include <alphamap_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	#include <specularmap_fragment>
	#include <normal_fragment_begin>
	#include <normal_fragment_maps>
	#include <emissivemap_fragment>
	#include <lights_lambert_fragment>
	#include <lights_fragment_begin>
	#include <lights_fragment_maps>
	#include <lights_fragment_end>
	#include <aomap_fragment>
	vec3 outgoingLight = reflectedLight.directDiffuse + reflectedLight.indirectDiffuse + totalEmissiveRadiance;
	#include <envmap_fragment>
	#include <opaque_fragment>
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
	#include <premultiplied_alpha_fragment>
	#include <dithering_fragment>
}`,o0=`#define MATCAP
varying vec3 vViewPosition;
#include <common>
#include <batching_pars_vertex>
#include <uv_pars_vertex>
#include <color_pars_vertex>
#include <displacementmap_pars_vertex>
#include <fog_pars_vertex>
#include <normal_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	#include <uv_vertex>
	#include <color_vertex>
	#include <morphinstance_vertex>
	#include <morphcolor_vertex>
	#include <batching_vertex>
	#include <beginnormal_vertex>
	#include <morphnormal_vertex>
	#include <skinbase_vertex>
	#include <skinnormal_vertex>
	#include <defaultnormal_vertex>
	#include <normal_vertex>
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <displacementmap_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	#include <fog_vertex>
	vViewPosition = - mvPosition.xyz;
}`,l0=`#define MATCAP
uniform vec3 diffuse;
uniform float opacity;
uniform sampler2D matcap;
varying vec3 vViewPosition;
#include <common>
#include <dithering_pars_fragment>
#include <color_pars_fragment>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <alphamap_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <fog_pars_fragment>
#include <normal_pars_fragment>
#include <bumpmap_pars_fragment>
#include <normalmap_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( diffuse, opacity );
	#include <clipping_planes_fragment>
	#include <logdepthbuf_fragment>
	#include <map_fragment>
	#include <color_fragment>
	#include <alphamap_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	#include <normal_fragment_begin>
	#include <normal_fragment_maps>
	vec3 viewDir = normalize( vViewPosition );
	vec3 x = normalize( vec3( viewDir.z, 0.0, - viewDir.x ) );
	vec3 y = cross( viewDir, x );
	vec2 uv = vec2( dot( x, normal ), dot( y, normal ) ) * 0.495 + 0.5;
	#ifdef USE_MATCAP
		vec4 matcapColor = texture2D( matcap, uv );
	#else
		vec4 matcapColor = vec4( vec3( mix( 0.2, 0.8, uv.y ) ), 1.0 );
	#endif
	vec3 outgoingLight = diffuseColor.rgb * matcapColor.rgb;
	#include <opaque_fragment>
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
	#include <premultiplied_alpha_fragment>
	#include <dithering_fragment>
}`,c0=`#define NORMAL
#if defined( FLAT_SHADED ) || defined( USE_BUMPMAP ) || defined( USE_NORMALMAP_TANGENTSPACE )
	varying vec3 vViewPosition;
#endif
#include <common>
#include <batching_pars_vertex>
#include <uv_pars_vertex>
#include <displacementmap_pars_vertex>
#include <normal_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	#include <uv_vertex>
	#include <batching_vertex>
	#include <beginnormal_vertex>
	#include <morphinstance_vertex>
	#include <morphnormal_vertex>
	#include <skinbase_vertex>
	#include <skinnormal_vertex>
	#include <defaultnormal_vertex>
	#include <normal_vertex>
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <displacementmap_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
#if defined( FLAT_SHADED ) || defined( USE_BUMPMAP ) || defined( USE_NORMALMAP_TANGENTSPACE )
	vViewPosition = - mvPosition.xyz;
#endif
}`,h0=`#define NORMAL
uniform float opacity;
#if defined( FLAT_SHADED ) || defined( USE_BUMPMAP ) || defined( USE_NORMALMAP_TANGENTSPACE )
	varying vec3 vViewPosition;
#endif
#include <uv_pars_fragment>
#include <normal_pars_fragment>
#include <bumpmap_pars_fragment>
#include <normalmap_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( 0.0, 0.0, 0.0, opacity );
	#include <clipping_planes_fragment>
	#include <logdepthbuf_fragment>
	#include <normal_fragment_begin>
	#include <normal_fragment_maps>
	gl_FragColor = vec4( normalize( normal ) * 0.5 + 0.5, diffuseColor.a );
	#ifdef OPAQUE
		gl_FragColor.a = 1.0;
	#endif
}`,u0=`#define PHONG
varying vec3 vViewPosition;
#include <common>
#include <batching_pars_vertex>
#include <uv_pars_vertex>
#include <displacementmap_pars_vertex>
#include <envmap_pars_vertex>
#include <color_pars_vertex>
#include <fog_pars_vertex>
#include <normal_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <shadowmap_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	#include <uv_vertex>
	#include <color_vertex>
	#include <morphcolor_vertex>
	#include <batching_vertex>
	#include <beginnormal_vertex>
	#include <morphinstance_vertex>
	#include <morphnormal_vertex>
	#include <skinbase_vertex>
	#include <skinnormal_vertex>
	#include <defaultnormal_vertex>
	#include <normal_vertex>
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <displacementmap_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	vViewPosition = - mvPosition.xyz;
	#include <worldpos_vertex>
	#include <envmap_vertex>
	#include <shadowmap_vertex>
	#include <fog_vertex>
}`,d0=`#define PHONG
uniform vec3 diffuse;
uniform vec3 emissive;
uniform vec3 specular;
uniform float shininess;
uniform float opacity;
#include <common>
#include <dithering_pars_fragment>
#include <color_pars_fragment>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <alphamap_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <aomap_pars_fragment>
#include <lightmap_pars_fragment>
#include <emissivemap_pars_fragment>
#include <envmap_common_pars_fragment>
#include <envmap_pars_fragment>
#include <envmap_physical_pars_fragment>
#include <fog_pars_fragment>
#include <bsdfs>
#include <lights_pars_begin>
#include <normal_pars_fragment>
#include <lights_phong_pars_fragment>
#include <shadowmap_pars_fragment>
#include <bumpmap_pars_fragment>
#include <normalmap_pars_fragment>
#include <specularmap_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( diffuse, opacity );
	#include <clipping_planes_fragment>
	ReflectedLight reflectedLight = ReflectedLight( vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ) );
	vec3 totalEmissiveRadiance = emissive;
	#include <logdepthbuf_fragment>
	#include <map_fragment>
	#include <color_fragment>
	#include <alphamap_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	#include <specularmap_fragment>
	#include <normal_fragment_begin>
	#include <normal_fragment_maps>
	#include <emissivemap_fragment>
	#include <lights_phong_fragment>
	#include <lights_fragment_begin>
	#include <lights_fragment_maps>
	#include <lights_fragment_end>
	#include <aomap_fragment>
	vec3 outgoingLight = reflectedLight.directDiffuse + reflectedLight.indirectDiffuse + reflectedLight.directSpecular + reflectedLight.indirectSpecular + totalEmissiveRadiance;
	#include <envmap_fragment>
	#include <opaque_fragment>
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
	#include <premultiplied_alpha_fragment>
	#include <dithering_fragment>
}`,f0=`#define STANDARD
varying vec3 vViewPosition;
#ifdef USE_TRANSMISSION
	varying vec3 vWorldPosition;
#endif
#include <common>
#include <batching_pars_vertex>
#include <uv_pars_vertex>
#include <displacementmap_pars_vertex>
#include <color_pars_vertex>
#include <fog_pars_vertex>
#include <normal_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <shadowmap_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	#include <uv_vertex>
	#include <color_vertex>
	#include <morphinstance_vertex>
	#include <morphcolor_vertex>
	#include <batching_vertex>
	#include <beginnormal_vertex>
	#include <morphnormal_vertex>
	#include <skinbase_vertex>
	#include <skinnormal_vertex>
	#include <defaultnormal_vertex>
	#include <normal_vertex>
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <displacementmap_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	vViewPosition = - mvPosition.xyz;
	#include <worldpos_vertex>
	#include <shadowmap_vertex>
	#include <fog_vertex>
#ifdef USE_TRANSMISSION
	vWorldPosition = worldPosition.xyz;
#endif
}`,p0=`#define STANDARD
#ifdef PHYSICAL
	#define IOR
	#define USE_SPECULAR
#endif
uniform vec3 diffuse;
uniform vec3 emissive;
uniform float roughness;
uniform float metalness;
uniform float opacity;
#ifdef IOR
	uniform float ior;
#endif
#ifdef USE_SPECULAR
	uniform float specularIntensity;
	uniform vec3 specularColor;
	#ifdef USE_SPECULAR_COLORMAP
		uniform sampler2D specularColorMap;
	#endif
	#ifdef USE_SPECULAR_INTENSITYMAP
		uniform sampler2D specularIntensityMap;
	#endif
#endif
#ifdef USE_CLEARCOAT
	uniform float clearcoat;
	uniform float clearcoatRoughness;
#endif
#ifdef USE_DIFFUSE_ROUGHNESS
	uniform float diffuseRoughness;
	#ifdef USE_DIFFUSE_ROUGHNESSMAP
		uniform sampler2D diffuseRoughnessMap;
	#endif
#endif
#ifdef USE_DISPERSION
	uniform float dispersion;
#endif
#ifdef USE_RETROREFLECTION
	uniform float retroreflectivity;
#endif
#ifdef USE_IRIDESCENCE
	uniform float iridescence;
	uniform float iridescenceIOR;
	uniform float iridescenceThicknessMinimum;
	uniform float iridescenceThicknessMaximum;
#endif
#ifdef USE_SHEEN
	uniform vec3 sheenColor;
	uniform float sheenRoughness;
	#ifdef USE_SHEEN_COLORMAP
		uniform sampler2D sheenColorMap;
	#endif
	#ifdef USE_SHEEN_ROUGHNESSMAP
		uniform sampler2D sheenRoughnessMap;
	#endif
#endif
#ifdef USE_ANISOTROPY
	uniform vec2 anisotropyVector;
	#ifdef USE_ANISOTROPYMAP
		uniform sampler2D anisotropyMap;
	#endif
#endif
varying vec3 vViewPosition;
#include <common>
#include <dithering_pars_fragment>
#include <color_pars_fragment>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <alphamap_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <aomap_pars_fragment>
#include <lightmap_pars_fragment>
#include <emissivemap_pars_fragment>
#include <iridescence_fragment>
#include <envmap_common_pars_fragment>
#include <envmap_physical_pars_fragment>
#include <fog_pars_fragment>
#include <lights_pars_begin>
#include <normal_pars_fragment>
#include <lights_physical_pars_fragment>
#include <transmission_pars_fragment>
#include <shadowmap_pars_fragment>
#include <bumpmap_pars_fragment>
#include <normalmap_pars_fragment>
#include <clearcoat_pars_fragment>
#include <iridescence_pars_fragment>
#include <roughnessmap_pars_fragment>
#include <metalnessmap_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( diffuse, opacity );
	#include <clipping_planes_fragment>
	ReflectedLight reflectedLight = ReflectedLight( vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ) );
	vec3 totalEmissiveRadiance = emissive;
	#include <logdepthbuf_fragment>
	#include <map_fragment>
	#include <color_fragment>
	#include <alphamap_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	#include <roughnessmap_fragment>
	#include <metalnessmap_fragment>
	#include <normal_fragment_begin>
	#include <normal_fragment_maps>
	#include <clearcoat_normal_fragment_begin>
	#include <clearcoat_normal_fragment_maps>
	#include <emissivemap_fragment>
	#include <lights_physical_fragment>
	#include <lights_fragment_begin>
	#include <lights_fragment_maps>
	#include <lights_fragment_end>
	#include <aomap_fragment>
	vec3 totalDiffuse = reflectedLight.directDiffuse + reflectedLight.indirectDiffuse;
	vec3 totalSpecular = reflectedLight.directSpecular + reflectedLight.indirectSpecular;
	#include <transmission_fragment>
	vec3 outgoingLight = totalDiffuse + totalSpecular + totalEmissiveRadiance;
	#ifdef USE_SHEEN
 
		outgoingLight = outgoingLight + sheenSpecularDirect + sheenSpecularIndirect;
 
 	#endif
	#ifdef USE_CLEARCOAT
		float dotNVcc = saturate( dot( geometryClearcoatNormal, geometryViewDir ) );
		vec3 Fcc = F_Schlick( material.clearcoatF0, material.clearcoatF90, dotNVcc );
		outgoingLight = outgoingLight * ( 1.0 - material.clearcoat * Fcc ) + ( clearcoatSpecularDirect + clearcoatSpecularIndirect ) * material.clearcoat;
	#endif
	#include <opaque_fragment>
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
	#include <premultiplied_alpha_fragment>
	#include <dithering_fragment>
}`,m0=`#define TOON
varying vec3 vViewPosition;
#include <common>
#include <batching_pars_vertex>
#include <uv_pars_vertex>
#include <displacementmap_pars_vertex>
#include <color_pars_vertex>
#include <fog_pars_vertex>
#include <normal_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <shadowmap_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	#include <uv_vertex>
	#include <color_vertex>
	#include <morphinstance_vertex>
	#include <morphcolor_vertex>
	#include <batching_vertex>
	#include <beginnormal_vertex>
	#include <morphnormal_vertex>
	#include <skinbase_vertex>
	#include <skinnormal_vertex>
	#include <defaultnormal_vertex>
	#include <normal_vertex>
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <displacementmap_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	vViewPosition = - mvPosition.xyz;
	#include <worldpos_vertex>
	#include <shadowmap_vertex>
	#include <fog_vertex>
}`,g0=`#define TOON
uniform vec3 diffuse;
uniform vec3 emissive;
uniform float opacity;
#include <common>
#include <dithering_pars_fragment>
#include <color_pars_fragment>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <alphamap_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <aomap_pars_fragment>
#include <lightmap_pars_fragment>
#include <emissivemap_pars_fragment>
#include <gradientmap_pars_fragment>
#include <fog_pars_fragment>
#include <bsdfs>
#include <lights_pars_begin>
#include <normal_pars_fragment>
#include <lights_toon_pars_fragment>
#include <shadowmap_pars_fragment>
#include <bumpmap_pars_fragment>
#include <normalmap_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( diffuse, opacity );
	#include <clipping_planes_fragment>
	ReflectedLight reflectedLight = ReflectedLight( vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ), vec3( 0.0 ) );
	vec3 totalEmissiveRadiance = emissive;
	#include <logdepthbuf_fragment>
	#include <map_fragment>
	#include <color_fragment>
	#include <alphamap_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	#include <normal_fragment_begin>
	#include <normal_fragment_maps>
	#include <emissivemap_fragment>
	#include <lights_toon_fragment>
	#include <lights_fragment_begin>
	#include <lights_fragment_maps>
	#include <lights_fragment_end>
	#include <aomap_fragment>
	vec3 outgoingLight = reflectedLight.directDiffuse + reflectedLight.indirectDiffuse + totalEmissiveRadiance;
	#include <opaque_fragment>
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
	#include <premultiplied_alpha_fragment>
	#include <dithering_fragment>
}`,_0=`uniform float size;
uniform float scale;
#include <common>
#include <color_pars_vertex>
#include <fog_pars_vertex>
#include <morphtarget_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
#ifdef USE_POINTS_UV
	varying vec2 vUv;
	uniform mat3 uvTransform;
#endif
void main() {
	#ifdef USE_POINTS_UV
		vUv = ( uvTransform * vec3( uv, 1 ) ).xy;
	#endif
	#include <color_vertex>
	#include <morphinstance_vertex>
	#include <morphcolor_vertex>
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <project_vertex>
	gl_PointSize = size;
	#ifdef USE_SIZEATTENUATION
		bool isPerspective = isPerspectiveMatrix( projectionMatrix );
		if ( isPerspective ) gl_PointSize *= ( scale / - mvPosition.z );
	#endif
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	#include <worldpos_vertex>
	#include <fog_vertex>
}`,x0=`uniform vec3 diffuse;
uniform float opacity;
#include <common>
#include <color_pars_fragment>
#include <map_particle_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <fog_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( diffuse, opacity );
	#include <clipping_planes_fragment>
	vec3 outgoingLight = vec3( 0.0 );
	#include <logdepthbuf_fragment>
	#include <map_particle_fragment>
	#include <color_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	outgoingLight = diffuseColor.rgb;
	#include <opaque_fragment>
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
	#include <premultiplied_alpha_fragment>
}`,v0=`#include <common>
#include <batching_pars_vertex>
#include <fog_pars_vertex>
#include <morphtarget_pars_vertex>
#include <skinning_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <shadowmap_pars_vertex>
void main() {
	#include <batching_vertex>
	#include <beginnormal_vertex>
	#include <morphinstance_vertex>
	#include <morphnormal_vertex>
	#include <skinbase_vertex>
	#include <skinnormal_vertex>
	#include <defaultnormal_vertex>
	#include <begin_vertex>
	#include <morphtarget_vertex>
	#include <skinning_vertex>
	#include <project_vertex>
	#include <logdepthbuf_vertex>
	#include <worldpos_vertex>
	#include <shadowmap_vertex>
	#include <fog_vertex>
}`,y0=`uniform vec3 color;
uniform float opacity;
#include <common>
#include <fog_pars_fragment>
#include <bsdfs>
#include <lights_pars_begin>
#include <logdepthbuf_pars_fragment>
#include <shadowmap_pars_fragment>
#include <shadowmask_pars_fragment>
void main() {
	#include <logdepthbuf_fragment>
	gl_FragColor = vec4( color, opacity * ( 1.0 - getShadowMask() ) );
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
	#include <premultiplied_alpha_fragment>
}`,b0=`uniform float rotation;
uniform vec2 center;
#include <common>
#include <uv_pars_vertex>
#include <fog_pars_vertex>
#include <logdepthbuf_pars_vertex>
#include <clipping_planes_pars_vertex>
void main() {
	#include <uv_vertex>
	vec4 mvPosition = modelViewMatrix[ 3 ];
	vec2 scale = vec2( length( modelMatrix[ 0 ].xyz ), length( modelMatrix[ 1 ].xyz ) );
	#ifndef USE_SIZEATTENUATION
		bool isPerspective = isPerspectiveMatrix( projectionMatrix );
		if ( isPerspective ) scale *= - mvPosition.z;
	#endif
	vec2 alignedPosition = ( position.xy - ( center - vec2( 0.5 ) ) ) * scale;
	vec2 rotatedPosition;
	rotatedPosition.x = cos( rotation ) * alignedPosition.x - sin( rotation ) * alignedPosition.y;
	rotatedPosition.y = sin( rotation ) * alignedPosition.x + cos( rotation ) * alignedPosition.y;
	mvPosition.xy += rotatedPosition;
	gl_Position = projectionMatrix * mvPosition;
	#include <logdepthbuf_vertex>
	#include <clipping_planes_vertex>
	#include <fog_vertex>
}`,S0=`uniform vec3 diffuse;
uniform float opacity;
#include <common>
#include <uv_pars_fragment>
#include <map_pars_fragment>
#include <alphamap_pars_fragment>
#include <alphatest_pars_fragment>
#include <alphahash_pars_fragment>
#include <fog_pars_fragment>
#include <logdepthbuf_pars_fragment>
#include <clipping_planes_pars_fragment>
void main() {
	vec4 diffuseColor = vec4( diffuse, opacity );
	#include <clipping_planes_fragment>
	vec3 outgoingLight = vec3( 0.0 );
	#include <logdepthbuf_fragment>
	#include <map_fragment>
	#include <alphamap_fragment>
	#include <alphatest_fragment>
	#include <alphahash_fragment>
	outgoingLight = diffuseColor.rgb;
	#include <opaque_fragment>
	#include <tonemapping_fragment>
	#include <colorspace_fragment>
	#include <fog_fragment>
}`,$t={alphahash_fragment:Wp,alphahash_pars_fragment:$p,alphamap_fragment:Xp,alphamap_pars_fragment:qp,alphatest_fragment:Yp,alphatest_pars_fragment:Zp,aomap_fragment:Jp,aomap_pars_fragment:jp,batching_pars_vertex:Kp,batching_vertex:Qp,begin_vertex:tm,beginnormal_vertex:em,bsdfs:nm,iridescence_fragment:im,bumpmap_pars_fragment:sm,clipping_planes_fragment:rm,clipping_planes_pars_fragment:am,clipping_planes_pars_vertex:om,clipping_planes_vertex:lm,color_fragment:cm,color_pars_fragment:hm,color_pars_vertex:um,color_vertex:dm,common:fm,defaultnormal_vertex:pm,displacementmap_pars_vertex:mm,displacementmap_vertex:gm,emissivemap_fragment:_m,emissivemap_pars_fragment:xm,colorspace_fragment:vm,colorspace_pars_fragment:ym,envmap_fragment:bm,envmap_common_pars_fragment:Sm,envmap_pars_fragment:Mm,envmap_pars_vertex:wm,envmap_physical_pars_fragment:Um,envmap_vertex:Em,fog_vertex:Am,fog_pars_vertex:Tm,fog_fragment:Cm,fog_pars_fragment:Rm,gradientmap_pars_fragment:Pm,lightmap_pars_fragment:Im,lights_lambert_fragment:Lm,lights_lambert_pars_fragment:Dm,lights_pars_begin:Nm,lights_toon_fragment:Fm,lights_toon_pars_fragment:Om,lights_phong_fragment:Bm,lights_phong_pars_fragment:km,lights_physical_fragment:zm,lights_physical_pars_fragment:Vm,lights_fragment_begin:Hm,lights_fragment_maps:Gm,lights_fragment_end:Wm,lightprobes_pars_fragment:$m,logdepthbuf_fragment:Xm,logdepthbuf_pars_fragment:qm,logdepthbuf_pars_vertex:Ym,logdepthbuf_vertex:Zm,map_fragment:Jm,map_pars_fragment:jm,map_particle_fragment:Km,map_particle_pars_fragment:Qm,metalnessmap_fragment:tg,metalnessmap_pars_fragment:eg,morphinstance_vertex:ng,morphcolor_vertex:ig,morphnormal_vertex:sg,morphtarget_pars_vertex:rg,morphtarget_vertex:ag,normal_fragment_begin:og,normal_fragment_maps:lg,normal_pars_fragment:cg,normal_pars_vertex:hg,normal_vertex:ug,normalmap_pars_fragment:dg,clearcoat_normal_fragment_begin:fg,clearcoat_normal_fragment_maps:pg,clearcoat_pars_fragment:mg,iridescence_pars_fragment:gg,opaque_fragment:_g,packing:xg,premultiplied_alpha_fragment:vg,project_vertex:yg,dithering_fragment:bg,dithering_pars_fragment:Sg,roughnessmap_fragment:Mg,roughnessmap_pars_fragment:wg,shadowmap_pars_fragment:Eg,shadowmap_pars_vertex:Ag,shadowmap_vertex:Tg,shadowmask_pars_fragment:Cg,skinbase_vertex:Rg,skinning_pars_vertex:Pg,skinning_vertex:Ig,skinnormal_vertex:Lg,specularmap_fragment:Dg,specularmap_pars_fragment:Ng,tonemapping_fragment:Ug,tonemapping_pars_fragment:Fg,transmission_fragment:Og,transmission_pars_fragment:Bg,uv_pars_fragment:kg,uv_pars_vertex:zg,uv_vertex:Vg,worldpos_vertex:Hg,background_vert:Gg,background_frag:Wg,backgroundCube_vert:$g,backgroundCube_frag:Xg,cube_vert:qg,cube_frag:Yg,depth_vert:Zg,depth_frag:Jg,distance_vert:jg,distance_frag:Kg,equirect_vert:Qg,equirect_frag:t0,linedashed_vert:e0,linedashed_frag:n0,meshbasic_vert:i0,meshbasic_frag:s0,meshlambert_vert:r0,meshlambert_frag:a0,meshmatcap_vert:o0,meshmatcap_frag:l0,meshnormal_vert:c0,meshnormal_frag:h0,meshphong_vert:u0,meshphong_frag:d0,meshphysical_vert:f0,meshphysical_frag:p0,meshtoon_vert:m0,meshtoon_frag:g0,points_vert:_0,points_frag:x0,shadow_vert:v0,shadow_frag:y0,sprite_vert:b0,sprite_frag:S0},vt={common:{diffuse:{value:new Ht(16777215)},opacity:{value:1},map:{value:null},mapTransform:{value:new Vt},alphaMap:{value:null},alphaMapTransform:{value:new Vt},alphaTest:{value:0}},specularmap:{specularMap:{value:null},specularMapTransform:{value:new Vt}},envmap:{envMap:{value:null},envMapRotation:{value:new Vt},reflectivity:{value:1},ior:{value:1.5},refractionRatio:{value:.98},dfgLUT:{value:null}},aomap:{aoMap:{value:null},aoMapIntensity:{value:1},aoMapTransform:{value:new Vt}},lightmap:{lightMap:{value:null},lightMapIntensity:{value:1},lightMapTransform:{value:new Vt}},bumpmap:{bumpMap:{value:null},bumpMapTransform:{value:new Vt},bumpScale:{value:1}},normalmap:{normalMap:{value:null},normalMapTransform:{value:new Vt},normalScale:{value:new Ft(1,1)}},displacementmap:{displacementMap:{value:null},displacementMapTransform:{value:new Vt},displacementScale:{value:1},displacementBias:{value:0}},emissivemap:{emissiveMap:{value:null},emissiveMapTransform:{value:new Vt}},metalnessmap:{metalnessMap:{value:null},metalnessMapTransform:{value:new Vt}},roughnessmap:{roughnessMap:{value:null},roughnessMapTransform:{value:new Vt}},gradientmap:{gradientMap:{value:null}},fog:{fogDensity:{value:25e-5},fogNear:{value:1},fogFar:{value:2e3},fogColor:{value:new Ht(16777215)}},lights:{ambientLightColor:{value:[]},lightProbe:{value:[]},sunLights:{value:[],properties:{direction:{},color:{}}},sunLightShadows:{value:[],properties:{shadowIntensity:1,shadowBias:{},shadowNormalBias:{},shadowRadius:{},shadowMapSize:{}}},sunShadowMatrix:{value:[]},sunShadowCascade:{value:[]},directionalLights:{value:[],properties:{direction:{},color:{}}},directionalLightShadows:{value:[],properties:{shadowIntensity:1,shadowBias:{},shadowNormalBias:{},shadowRadius:{},shadowMapSize:{}}},directionalShadowMatrix:{value:[]},spotLights:{value:[],properties:{color:{},position:{},direction:{},distance:{},coneCos:{},penumbraCos:{},decay:{}}},spotLightShadows:{value:[],properties:{shadowIntensity:1,shadowBias:{},shadowNormalBias:{},shadowRadius:{},shadowMapSize:{}}},spotLightMap:{value:[]},spotLightMatrix:{value:[]},pointLights:{value:[],properties:{color:{},position:{},decay:{},distance:{}}},pointLightShadows:{value:[],properties:{shadowIntensity:1,shadowBias:{},shadowNormalBias:{},shadowRadius:{},shadowMapSize:{},shadowCameraNear:{},shadowCameraFar:{}}},pointShadowMatrix:{value:[]},hemisphereLights:{value:[],properties:{direction:{},skyColor:{},groundColor:{}}},rectAreaLights:{value:[],properties:{color:{},position:{},width:{},height:{}}},ltc_1:{value:null},ltc_2:{value:null},probesSH:{value:[]},probesMin:{value:[]},probesMax:{value:[]},probesResolution:{value:[]}},points:{diffuse:{value:new Ht(16777215)},opacity:{value:1},size:{value:1},scale:{value:1},map:{value:null},alphaMap:{value:null},alphaMapTransform:{value:new Vt},alphaTest:{value:0},uvTransform:{value:new Vt}},sprite:{diffuse:{value:new Ht(16777215)},opacity:{value:1},center:{value:new Ft(.5,.5)},rotation:{value:0},map:{value:null},mapTransform:{value:new Vt},alphaMap:{value:null},alphaMapTransform:{value:new Vt},alphaTest:{value:0}}},nn={basic:{uniforms:Ke([vt.common,vt.specularmap,vt.envmap,vt.aomap,vt.lightmap,vt.fog]),vertexShader:$t.meshbasic_vert,fragmentShader:$t.meshbasic_frag},lambert:{uniforms:Ke([vt.common,vt.specularmap,vt.envmap,vt.aomap,vt.lightmap,vt.emissivemap,vt.bumpmap,vt.normalmap,vt.displacementmap,vt.fog,vt.lights,{emissive:{value:new Ht(0)},envMapIntensity:{value:1}}]),vertexShader:$t.meshlambert_vert,fragmentShader:$t.meshlambert_frag},phong:{uniforms:Ke([vt.common,vt.specularmap,vt.envmap,vt.aomap,vt.lightmap,vt.emissivemap,vt.bumpmap,vt.normalmap,vt.displacementmap,vt.fog,vt.lights,{emissive:{value:new Ht(0)},specular:{value:new Ht(1118481)},shininess:{value:30},envMapIntensity:{value:1}}]),vertexShader:$t.meshphong_vert,fragmentShader:$t.meshphong_frag},standard:{uniforms:Ke([vt.common,vt.envmap,vt.aomap,vt.lightmap,vt.emissivemap,vt.bumpmap,vt.normalmap,vt.displacementmap,vt.roughnessmap,vt.metalnessmap,vt.fog,vt.lights,{emissive:{value:new Ht(0)},roughness:{value:1},metalness:{value:0},envMapIntensity:{value:1}}]),vertexShader:$t.meshphysical_vert,fragmentShader:$t.meshphysical_frag},toon:{uniforms:Ke([vt.common,vt.aomap,vt.lightmap,vt.emissivemap,vt.bumpmap,vt.normalmap,vt.displacementmap,vt.gradientmap,vt.fog,vt.lights,{emissive:{value:new Ht(0)}}]),vertexShader:$t.meshtoon_vert,fragmentShader:$t.meshtoon_frag},matcap:{uniforms:Ke([vt.common,vt.bumpmap,vt.normalmap,vt.displacementmap,vt.fog,{matcap:{value:null}}]),vertexShader:$t.meshmatcap_vert,fragmentShader:$t.meshmatcap_frag},points:{uniforms:Ke([vt.points,vt.fog]),vertexShader:$t.points_vert,fragmentShader:$t.points_frag},dashed:{uniforms:Ke([vt.common,vt.fog,{scale:{value:1},dashSize:{value:1},totalSize:{value:2}}]),vertexShader:$t.linedashed_vert,fragmentShader:$t.linedashed_frag},depth:{uniforms:Ke([vt.common,vt.displacementmap]),vertexShader:$t.depth_vert,fragmentShader:$t.depth_frag},normal:{uniforms:Ke([vt.common,vt.bumpmap,vt.normalmap,vt.displacementmap,{opacity:{value:1}}]),vertexShader:$t.meshnormal_vert,fragmentShader:$t.meshnormal_frag},sprite:{uniforms:Ke([vt.sprite,vt.fog]),vertexShader:$t.sprite_vert,fragmentShader:$t.sprite_frag},background:{uniforms:{uvTransform:{value:new Vt},t2D:{value:null},backgroundIntensity:{value:1}},vertexShader:$t.background_vert,fragmentShader:$t.background_frag},backgroundCube:{uniforms:{envMap:{value:null},backgroundBlurriness:{value:0},backgroundIntensity:{value:1},backgroundRotation:{value:new Vt}},vertexShader:$t.backgroundCube_vert,fragmentShader:$t.backgroundCube_frag},cube:{uniforms:{tCube:{value:null},tFlip:{value:-1},opacity:{value:1}},vertexShader:$t.cube_vert,fragmentShader:$t.cube_frag},equirect:{uniforms:{tEquirect:{value:null}},vertexShader:$t.equirect_vert,fragmentShader:$t.equirect_frag},distance:{uniforms:Ke([vt.common,vt.displacementmap,{referencePosition:{value:new O},nearDistance:{value:1},farDistance:{value:1e3}}]),vertexShader:$t.distance_vert,fragmentShader:$t.distance_frag},shadow:{uniforms:Ke([vt.lights,vt.fog,{color:{value:new Ht(0)},opacity:{value:1}}]),vertexShader:$t.shadow_vert,fragmentShader:$t.shadow_frag}};nn.physical={uniforms:Ke([nn.standard.uniforms,{clearcoat:{value:0},clearcoatMap:{value:null},clearcoatMapTransform:{value:new Vt},clearcoatNormalMap:{value:null},clearcoatNormalMapTransform:{value:new Vt},clearcoatNormalScale:{value:new Ft(1,1)},clearcoatRoughness:{value:0},clearcoatRoughnessMap:{value:null},clearcoatRoughnessMapTransform:{value:new Vt},diffuseRoughness:{value:0},diffuseRoughnessMap:{value:null},diffuseRoughnessMapTransform:{value:new Vt},dispersion:{value:0},retroreflectivity:{value:0},iridescence:{value:0},iridescenceMap:{value:null},iridescenceMapTransform:{value:new Vt},iridescenceIOR:{value:1.3},iridescenceThicknessMinimum:{value:100},iridescenceThicknessMaximum:{value:400},iridescenceThicknessMap:{value:null},iridescenceThicknessMapTransform:{value:new Vt},sheen:{value:0},sheenColor:{value:new Ht(0)},sheenColorMap:{value:null},sheenColorMapTransform:{value:new Vt},sheenRoughness:{value:1},sheenRoughnessMap:{value:null},sheenRoughnessMapTransform:{value:new Vt},transmission:{value:0},transmissionMap:{value:null},transmissionMapTransform:{value:new Vt},transmissionSamplerSize:{value:new Ft},transmissionSamplerMap:{value:null},thickness:{value:0},thicknessMap:{value:null},thicknessMapTransform:{value:new Vt},attenuationDistance:{value:0},attenuationColor:{value:new Ht(0)},specularColor:{value:new Ht(1,1,1)},specularColorMap:{value:null},specularColorMapTransform:{value:new Vt},specularIntensity:{value:1},specularIntensityMap:{value:null},specularIntensityMapTransform:{value:new Vt},anisotropyVector:{value:new Ft},anisotropyMap:{value:null},anisotropyMapTransform:{value:new Vt}}]),vertexShader:$t.meshphysical_vert,fragmentShader:$t.meshphysical_frag};var $o={r:0,b:0,g:0},M0=new Jt,fd=new Vt;fd.set(-1,0,0,0,1,0,0,0,1);function w0(i,t,e,n,s,r){let a=new Ht(0),o=s===!0?0:1,l,c,h=null,d=0,u=null;function m(y){let w=y.isScene===!0?y.background:null;if(w&&w.isTexture){let M=y.backgroundBlurriness>0;w=t.get(w,M)}return w}function p(y){let w=!1,M=m(y);M===null?f(a,o):M&&M.isColor&&(f(M,1),w=!0);let A=i.xr.getEnvironmentBlendMode();A==="additive"?e.buffers.color.setClear(0,0,0,1,r):A==="alpha-blend"&&e.buffers.color.setClear(0,0,0,0,r),(i.autoClear||w)&&(e.buffers.depth.setTest(!0),e.buffers.depth.setMask(!0),e.buffers.color.setMask(!0),i.clear(i.autoClearColor,i.autoClearDepth,i.autoClearStencil))}function x(y,w){let M=m(w);M&&M.isCubeTexture?(c===void 0&&(c=new xe(new xi(1,1,1),new vn({name:"BackgroundCubeMaterial",uniforms:qi(nn.backgroundCube.uniforms),vertexShader:nn.backgroundCube.vertexShader,fragmentShader:nn.backgroundCube.fragmentShader,side:Ve,depthTest:!1,depthWrite:!1,fog:!1,allowOverride:!1})),c.geometry.deleteAttribute("normal"),c.geometry.deleteAttribute("uv"),c.onBeforeRender=function(A,C,v){this.matrixWorld.copyPosition(v.matrixWorld)},Object.defineProperty(c.material,"envMap",{get:function(){return this.uniforms.envMap.value}}),n.update(c)),c.material.uniforms.envMap.value=M,c.material.uniforms.backgroundBlurriness.value=w.backgroundBlurriness,c.material.uniforms.backgroundIntensity.value=w.backgroundIntensity,c.material.uniforms.backgroundRotation.value.setFromMatrix4(M0.makeRotationFromEuler(w.backgroundRotation)).transpose(),M.isRenderTargetTexture===!1&&c.material.uniforms.backgroundRotation.value.premultiply(fd),c.material.toneMapped=Zt.getTransfer(M.colorSpace)!==se,(h!==M||d!==M.version||u!==i.toneMapping)&&(c.material.needsUpdate=!0,h=M,d=M.version,u=i.toneMapping),c.layers.enableAll(),y.unshift(c,c.geometry,c.material,0,0,null)):M&&M.isTexture&&(l===void 0&&(l=new xe(new fr(2,2),new vn({name:"BackgroundMaterial",uniforms:qi(nn.background.uniforms),vertexShader:nn.background.vertexShader,fragmentShader:nn.background.fragmentShader,side:Ei,depthTest:!1,depthWrite:!1,fog:!1,allowOverride:!1})),l.geometry.deleteAttribute("normal"),Object.defineProperty(l.material,"map",{get:function(){return this.uniforms.t2D.value}}),n.update(l)),l.material.uniforms.t2D.value=M,l.material.uniforms.backgroundIntensity.value=w.backgroundIntensity,l.material.toneMapped=Zt.getTransfer(M.colorSpace)!==se,M.matrixAutoUpdate===!0&&M.updateMatrix(),l.material.uniforms.uvTransform.value.copy(M.matrix),(h!==M||d!==M.version||u!==i.toneMapping)&&(l.material.needsUpdate=!0,h=M,d=M.version,u=i.toneMapping),l.layers.enableAll(),y.unshift(l,l.geometry,l.material,0,0,null))}function f(y,w){y.getRGB($o,wc(i)),e.buffers.color.setClear($o.r,$o.g,$o.b,w,r)}function _(){c!==void 0&&(c.geometry.dispose(),c.material.dispose(),c=void 0),l!==void 0&&(l.geometry.dispose(),l.material.dispose(),l=void 0)}return{getClearColor:function(){return a},setClearColor:function(y,w=1){a.set(y),o=w,f(a,o)},getClearAlpha:function(){return o},setClearAlpha:function(y){o=y,f(a,o)},render:p,addToRenderList:x,dispose:_}}function E0(i,t){let e=i.getParameter(i.MAX_VERTEX_ATTRIBS),n={},s=u(null),r=s,a=!1;function o(P,I,F,L,V){let G=!1,H=d(P,L,F,I);r!==H&&(r=H,c(r.object)),G=m(P,L,F,V),G&&p(P,L,F,V),V!==null&&t.update(V,i.ELEMENT_ARRAY_BUFFER),(G||a)&&(a=!1,M(P,I,F,L),V!==null&&i.bindBuffer(i.ELEMENT_ARRAY_BUFFER,t.get(V).buffer))}function l(){return i.createVertexArray()}function c(P){return i.bindVertexArray(P)}function h(P){return i.deleteVertexArray(P)}function d(P,I,F,L){let V=L.wireframe===!0,G=n[I.id];G===void 0&&(G={},n[I.id]=G);let H=P.isInstancedMesh===!0?P.id:0,st=G[H];st===void 0&&(st={},G[H]=st);let q=st[F.id];q===void 0&&(q={},st[F.id]=q);let Q=q[V];return Q===void 0&&(Q=u(l()),q[V]=Q),Q}function u(P){let I=[],F=[],L=[];for(let V=0;V<e;V++)I[V]=0,F[V]=0,L[V]=0;return{geometry:null,program:null,wireframe:!1,newAttributes:I,enabledAttributes:F,attributeDivisors:L,object:P,attributes:{},index:null}}function m(P,I,F,L){let V=r.attributes,G=I.attributes,H=0,st=F.getAttributes();for(let q in st)if(st[q].location>=0){let it=V[q],St=G[q];if(St===void 0&&(q==="instanceMatrix"&&P.instanceMatrix&&(St=P.instanceMatrix),q==="instanceColor"&&P.instanceColor&&(St=P.instanceColor)),it===void 0||it.attribute!==St||St&&it.data!==St.data)return!0;H++}return r.attributesNum!==H||r.index!==L}function p(P,I,F,L){let V={},G=I.attributes,H=0,st=F.getAttributes();for(let q in st)if(st[q].location>=0){let it=G[q];it===void 0&&(q==="instanceMatrix"&&P.instanceMatrix&&(it=P.instanceMatrix),q==="instanceColor"&&P.instanceColor&&(it=P.instanceColor));let St={};St.attribute=it,it&&it.data&&(St.data=it.data),V[q]=St,H++}r.attributes=V,r.attributesNum=H,r.index=L}function x(){let P=r.newAttributes;for(let I=0,F=P.length;I<F;I++)P[I]=0}function f(P){_(P,0)}function _(P,I){let F=r.newAttributes,L=r.enabledAttributes,V=r.attributeDivisors;F[P]=1,L[P]===0&&(i.enableVertexAttribArray(P),L[P]=1),V[P]!==I&&(i.vertexAttribDivisor(P,I),V[P]=I)}function y(){let P=r.newAttributes,I=r.enabledAttributes;for(let F=0,L=I.length;F<L;F++)I[F]!==P[F]&&(i.disableVertexAttribArray(F),I[F]=0)}function w(P,I,F,L,V,G,H){H===!0?i.vertexAttribIPointer(P,I,F,V,G):i.vertexAttribPointer(P,I,F,L,V,G)}function M(P,I,F,L){x();let V=L.attributes,G=F.getAttributes(),H=I.defaultAttributeValues;for(let st in G){let q=G[st];if(q.location>=0){let Q=V[st];if(Q===void 0&&(st==="instanceMatrix"&&P.instanceMatrix&&(Q=P.instanceMatrix),st==="instanceColor"&&P.instanceColor&&(Q=P.instanceColor)),Q!==void 0){let it=Q.normalized,St=Q.itemSize,Ot=t.get(Q);if(Ot===void 0)continue;let tt=Ot.buffer,dt=Ot.type,Mt=Ot.bytesPerElement,Pt=dt===i.INT||dt===i.UNSIGNED_INT||Q.gpuType===ao;if(Q.isInterleavedBufferAttribute){let gt=Q.data,Bt=gt.isInterleavedBuffer===!0?gt.stride:gt.itemSize,oe=Q.offset;if(gt.isInstancedInterleavedBuffer||gt.isInstancedBufferAttribute){for(let It=0;It<q.locationSize;It++)_(q.location+It,gt.meshPerAttribute);P.isInstancedMesh!==!0&&L._maxInstanceCount===void 0&&(L._maxInstanceCount=gt.meshPerAttribute*gt.count)}else for(let It=0;It<q.locationSize;It++)f(q.location+It);i.bindBuffer(i.ARRAY_BUFFER,tt);for(let It=0;It<q.locationSize;It++)w(q.location+It,St/q.locationSize,dt,it,Bt*Mt,(oe+St/q.locationSize*It)*Mt,Pt)}else{if(Q.isInstancedBufferAttribute){for(let gt=0;gt<q.locationSize;gt++)_(q.location+gt,Q.meshPerAttribute);P.isInstancedMesh!==!0&&L._maxInstanceCount===void 0&&(L._maxInstanceCount=Q.meshPerAttribute*Q.count)}else for(let gt=0;gt<q.locationSize;gt++)f(q.location+gt);i.bindBuffer(i.ARRAY_BUFFER,tt);for(let gt=0;gt<q.locationSize;gt++)w(q.location+gt,St/q.locationSize,dt,it,St*Mt,St/q.locationSize*gt*Mt,Pt)}}else if(H!==void 0){let it=H[st];if(it!==void 0)switch(it.length){case 2:i.vertexAttrib2fv(q.location,it);break;case 3:i.vertexAttrib3fv(q.location,it);break;case 4:i.vertexAttrib4fv(q.location,it);break;default:i.vertexAttrib1fv(q.location,it)}}}}y()}function A(){D();for(let P in n){let I=n[P];for(let F in I){let L=I[F];for(let V in L){let G=L[V];for(let H in G)h(G[H].object),delete G[H];delete L[V]}}delete n[P]}}function C(P){if(n[P.id]===void 0)return;let I=n[P.id];for(let F in I){let L=I[F];for(let V in L){let G=L[V];for(let H in G)h(G[H].object),delete G[H];delete L[V]}}delete n[P.id]}function v(P){for(let I in n){let F=n[I];for(let L in F){let V=F[L];if(V[P.id]===void 0)continue;let G=V[P.id];for(let H in G)h(G[H].object),delete G[H];delete V[P.id]}}}function b(P){for(let I in n){let F=n[I],L=P.isInstancedMesh===!0?P.id:0,V=F[L];if(V!==void 0){for(let G in V){let H=V[G];for(let st in H)h(H[st].object),delete H[st];delete V[G]}delete F[L],Object.keys(F).length===0&&delete n[I]}}}function D(){E(),a=!0,r!==s&&(r=s,c(r.object))}function E(){s.geometry=null,s.program=null,s.wireframe=!1}return{setup:o,reset:D,resetDefaultState:E,dispose:A,releaseStatesOfGeometry:C,releaseStatesOfObject:b,releaseStatesOfProgram:v,initAttributes:x,enableAttribute:f,disableUnusedAttributes:y}}function A0(i,t,e){let n;function s(l){n=l}function r(l,c){i.drawArrays(n,l,c),e.update(c,n,1)}function a(l,c,h){h!==0&&(i.drawArraysInstanced(n,l,c,h),e.update(c,n,h))}function o(l,c,h){if(h===0)return;t.get("WEBGL_multi_draw").multiDrawArraysWEBGL(n,l,0,c,0,h);let u=0;for(let m=0;m<h;m++)u+=c[m];e.update(u,n,1)}this.setMode=s,this.render=r,this.renderInstances=a,this.renderMultiDraw=o}function T0(i,t,e,n){let s;function r(){if(s!==void 0)return s;if(t.has("EXT_texture_filter_anisotropic")===!0){let v=t.get("EXT_texture_filter_anisotropic");s=i.getParameter(v.MAX_TEXTURE_MAX_ANISOTROPY_EXT)}else s=0;return s}function a(v){return!(v!==Nn&&n.convert(v)!==i.getParameter(i.IMPLEMENTATION_COLOR_READ_FORMAT))}function o(v){let b=v===Dn&&(t.has("EXT_color_buffer_half_float")||t.has("EXT_color_buffer_float"));return!(v!==on&&v!==yn&&!b&&n.convert(v)!==i.getParameter(i.IMPLEMENTATION_COLOR_READ_TYPE))}function l(v){if(v==="highp"){if(i.getShaderPrecisionFormat(i.VERTEX_SHADER,i.HIGH_FLOAT).precision>0&&i.getShaderPrecisionFormat(i.FRAGMENT_SHADER,i.HIGH_FLOAT).precision>0)return"highp";v="mediump"}return v==="mediump"&&i.getShaderPrecisionFormat(i.VERTEX_SHADER,i.MEDIUM_FLOAT).precision>0&&i.getShaderPrecisionFormat(i.FRAGMENT_SHADER,i.MEDIUM_FLOAT).precision>0?"mediump":"lowp"}let c=e.precision!==void 0?e.precision:"highp",h=l(c);h!==c&&(Ut("WebGLRenderer:",c,"not supported, using",h,"instead."),c=h);let d=e.reversedDepthBuffer===!0&&t.has("EXT_clip_control"),u=e.logarithmicDepthBuffer===!0&&d===!1;e.reversedDepthBuffer===!0&&d===!1&&Ut("WebGLRenderer: Unable to use reversed depth buffer due to missing EXT_clip_control extension. Fallback to default depth buffer."),e.logarithmicDepthBuffer===!0&&d===!0&&Ut("WebGLRenderer: Logarithmic depth buffer is ignored when reversed depth buffer is enabled.");let m=i.getParameter(i.MAX_TEXTURE_IMAGE_UNITS),p=i.getParameter(i.MAX_VERTEX_TEXTURE_IMAGE_UNITS),x=i.getParameter(i.MAX_TEXTURE_SIZE),f=i.getParameter(i.MAX_CUBE_MAP_TEXTURE_SIZE),_=i.getParameter(i.MAX_VERTEX_ATTRIBS),y=i.getParameter(i.MAX_VERTEX_UNIFORM_VECTORS),w=i.getParameter(i.MAX_VARYING_VECTORS),M=i.getParameter(i.MAX_FRAGMENT_UNIFORM_VECTORS),A=i.getParameter(i.MAX_SAMPLES),C=i.getParameter(i.SAMPLES);return{isWebGL2:!0,getMaxAnisotropy:r,getMaxPrecision:l,textureFormatReadable:a,textureTypeReadable:o,precision:c,logarithmicDepthBuffer:u,reversedDepthBuffer:d,maxTextures:m,maxVertexTextures:p,maxTextureSize:x,maxCubemapSize:f,maxAttributes:_,maxVertexUniforms:y,maxVaryings:w,maxFragmentUniforms:M,maxSamples:A,samples:C}}function C0(i){let t=this,e=null,n=0,s=!1,r=!1,a=new un,o=new Vt,l={value:null,needsUpdate:!1};this.uniform=l,this.numPlanes=0,this.numIntersection=0,this.init=function(d,u){let m=d.length!==0||u||n!==0||s;return s=u,n=d.length,m},this.beginShadows=function(){r=!0,h(null)},this.endShadows=function(){r=!1},this.setGlobalState=function(d,u){e=h(d,u,0)},this.setState=function(d,u,m){let p=d.clippingPlanes,x=d.clipIntersection,f=d.clipShadows,_=i.get(d);if(!s||p===null||p.length===0||r&&!f)r?h(null):c();else{let y=r?0:n,w=y*4,M=_.clippingState||null;l.value=M,M=h(p,u,w,m);for(let A=0;A!==w;++A)M[A]=e[A];_.clippingState=M,this.numIntersection=x?this.numPlanes:0,this.numPlanes+=y}};function c(){l.value!==e&&(l.value=e,l.needsUpdate=n>0),t.numPlanes=n,t.numIntersection=0}function h(d,u,m,p){let x=d!==null?d.length:0,f=null;if(x!==0){if(f=l.value,p!==!0||f===null){let _=m+x*4,y=u.matrixWorldInverse;o.getNormalMatrix(y),(f===null||f.length<_)&&(f=new Float32Array(_));for(let w=0,M=m;w!==x;++w,M+=4)a.copy(d[w]).applyMatrix4(y,o),a.normal.toArray(f,M),f[M+3]=a.constant}l.value=f,l.needsUpdate=!0}return t.numPlanes=x,t.numIntersection=0,f}}var zr=class extends dn{constructor(t=1,e={}){super(t,t,e),this.isWebGLCubeRenderTarget=!0;let n={width:t,height:t,depth:1},s=[n,n,n,n,n,n];this.texture=new hr(s),this._setTextureOptions(e),this.texture.isRenderTargetTexture=!0}fromEquirectangularTexture(t,e){this.texture.type=e.type,this.texture.colorSpace=e.colorSpace,this.texture.generateMipmaps=e.generateMipmaps,this.texture.minFilter=e.minFilter,this.texture.magFilter=e.magFilter;let n={uniforms:{tEquirect:{value:null}},vertexShader:`

				varying vec3 vWorldDirection;

				vec3 transformDirection( in vec3 dir, in mat4 matrix ) {

					return normalize( ( matrix * vec4( dir, 0.0 ) ).xyz );

				}

				void main() {

					vWorldDirection = transformDirection( position, modelMatrix );

					#include <begin_vertex>
					#include <project_vertex>

				}
			`,fragmentShader:`

				uniform sampler2D tEquirect;

				varying vec3 vWorldDirection;

				#include <common>

				void main() {

					vec3 direction = normalize( vWorldDirection );

					vec2 sampleUV = equirectUv( direction );

					gl_FragColor = texture2D( tEquirect, sampleUV );

				}
			`},s=new xi(5,5,5),r=new vn({name:"CubemapFromEquirect",uniforms:qi(n.uniforms),vertexShader:n.vertexShader,fragmentShader:n.fragmentShader,side:Ve,blending:Gi});r.uniforms.tEquirect.value=e;let a=new xe(s,r),o=e.minFilter;return e.minFilter===si&&(e.minFilter=en),new Cs(1,10,this).update(t,a),e.minFilter=o,a.geometry.dispose(),a.material.dispose(),this}clear(t,e=!0,n=!0,s=!0){let r=t.getRenderTarget();for(let a=0;a<6;a++)t.setRenderTarget(this,a),t.clear(e,n,s);t.setRenderTarget(r)}},$u=256,R0=3,P0=20,pd=256,md=16,I0=3,L0=new O,D0=new Ht,Ns=class i{constructor(t){this._renderer=t,this._cubeSize=0,this._sourceTarget=null,this._cubeCamera=new Cs(1,10,null),this._boxMesh=new xe(new xi(5,5,5),null),this._cubemapMaterial=null,this._equirectMaterial=null,this._blurMaterial=null,this._ggxMaterial=null,this._integrationMaterial=null}fromScene(t,e=0,n=.1,s=100,r={}){let{size:a=256,position:o=L0}=r,l=this._renderer;this._setSize(a);let c=this._allocateTarget(),h=this._getSourceTarget(!0);e>0&&(h.texture.mipmapsAutoUpdate=!1);let d=l.autoClear,u=l.autoClearColor,m=l.autoClearDepth,p=l.autoClearStencil,x=t.background;l.autoClear=!0,l.autoClearColor=!0,l.autoClearDepth=!0,l.autoClearStencil=!0,x===null&&(t.background=l.getClearColor(D0));let f=new Cs(n,s,h);return f.position.copy(o),f.update(l,t),l.autoClear=d,l.autoClearColor=u,l.autoClearDepth=m,l.autoClearStencil=p,t.background=x,e>0&&(h.texture.mipmapsAutoUpdate=!0,this._blur(c,e)),this._applyPMREM(c),c}fromEquirectangular(t,e=null){return this._fromTexture(t,e)}fromCubemap(t,e=null){return this._fromTexture(t,e)}compileCubemapShader(){this._cubemapMaterial===null&&(this._cubemapMaterial=Yu(),this._compileMaterial(this._cubemapMaterial))}compileEquirectangularShader(){this._equirectMaterial===null&&(this._equirectMaterial=qu(),this._compileMaterial(this._equirectMaterial))}dispose(){this._sourceTarget!==null&&this._sourceTarget.dispose(),this._cubemapMaterial!==null&&this._cubemapMaterial.dispose(),this._equirectMaterial!==null&&this._equirectMaterial.dispose(),this._blurMaterial!==null&&this._blurMaterial.dispose(),this._ggxMaterial!==null&&this._ggxMaterial.dispose(),this._integrationMaterial!==null&&this._integrationMaterial.dispose(),this._boxMesh.geometry.dispose()}static lodToRoughness(t,e){return e>0?1-Math.sqrt(1-t/e):0}_setSize(t){this._cubeSize=Math.max($u,bc(t))}_fromTexture(t,e){t.mapping===$i||t.mapping===Is?this._setSize(t.image.length===0?$u:t.image[0].width||t.image[0].image.width):this._setSize(t.image.width/4);let n=e||this._allocateTarget();return this._textureToCubemap(t),this._applyPMREM(n),n}_allocateTarget(){let t=this._cubeSize,e=Xu(t,!1,!1),n=Math.log2(t)-R0;for(let s=0;s<=n;s++)e.texture.mipmaps.push({width:t>>s,height:t>>s});return e.texture.name="PMREM",e.texture.isPMREMTexture=!0,e}_getSourceTarget(t=!1){let e=this._cubeSize,n=this._sourceTarget;return(n===null||n.width!==e||t&&n.depthBuffer===!1)&&(n!==null&&n.dispose(),this._sourceTarget=Xu(e,!0,t)),this._sourceTarget}_compileMaterial(t){this._boxMesh.material=t,this._renderer.compile(this._boxMesh,this._cubeCamera.children[0])}_renderCube(t,e,n){let s=this._boxMesh,r=this._cubeCamera;s.material=n,r.renderTarget=t,r.activeMipmapLevel=e;let a=t.width>>e;t.viewport.set(0,0,a,a),r.update(this._renderer,s),t.viewport.set(0,0,t.width,t.height)}_textureToCubemap(t){let e;t.mapping===$i||t.mapping===Is?(this._cubemapMaterial===null&&(this._cubemapMaterial=Yu()),e=this._cubemapMaterial,e.uniforms.flipEnvMap.value=t.isRenderTargetTexture===!1?-1:1):(this._equirectMaterial===null&&(this._equirectMaterial=qu()),e=this._equirectMaterial),e.uniforms.envMap.value=t,this._renderCube(this._getSourceTarget(),0,e)}_applyPMREM(t){this._ggxMaterial===null&&(this._ggxMaterial=N0(),this._integrationMaterial=U0());let e=this._cubeSize,n=t.texture.mipmaps.length-1,s=this._ggxMaterial.uniforms;s.envMap.value=this._sourceTarget.texture;let r=this._integrationMaterial.uniforms;r.envMap.value=this._sourceTarget.texture,r.sourceLod.value=Math.log2(e/md);for(let a=0;a<=n;a++){let o=i.lodToRoughness(a,n);if(a>n-I0)r.roughness.value=o,this._renderCube(t,a,this._integrationMaterial);else{let l=o>0?Math.log2(e)+.5*Math.log2(6/(pd*Math.pow(o,4)))+.5:0;s.roughness.value=o,s.lodBias.value=l,this._renderCube(t,a,this._ggxMaterial)}}}_blur(t,e){this._blurMaterial===null&&(this._blurMaterial=F0());let n=this._blurMaterial,s=n.uniforms,r=this._sourceTarget;s.sigma.value=Math.min(e,Math.PI)/Math.SQRT2,s.envMap.value=r.texture,this._renderCube(t,0,n),s.envMap.value=t.texture,this._renderCube(r,0,n)}};function Xu(i,t,e){return new zr(i,{minFilter:si,generateMipmaps:t,type:Dn,colorSpace:zi,depthBuffer:e})}function Vr(i,t,e){return new vn({name:i,uniforms:t,vertexShader:$t.cube_vert,fragmentShader:e,side:Ve,blending:Gi,depthTest:!1,depthWrite:!1})}function N0(){return Vr("PMREMGGXConvolution",{envMap:{value:null},roughness:{value:0},lodBias:{value:0}},`

		#define GGX_SAMPLES ${pd}u

		varying vec3 vWorldDirection;

		uniform samplerCube envMap;
		uniform float roughness;
		uniform float lodBias;

		#include <common>

		// Van der Corput radical inverse
		float radicalInverse_VdC( uint bits ) {

			bits = ( bits << 16u ) | ( bits >> 16u );
			bits = ( ( bits & 0x55555555u ) << 1u ) | ( ( bits & 0xAAAAAAAAu ) >> 1u );
			bits = ( ( bits & 0x33333333u ) << 2u ) | ( ( bits & 0xCCCCCCCCu ) >> 2u );
			bits = ( ( bits & 0x0F0F0F0Fu ) << 4u ) | ( ( bits & 0xF0F0F0F0u ) >> 4u );
			bits = ( ( bits & 0x00FF00FFu ) << 8u ) | ( ( bits & 0xFF00FF00u ) >> 8u );
			return float( bits ) * 2.3283064365386963e-10; // / 0x100000000

		}

		// Hammersley sequence
		vec2 hammersley( uint i, uint N ) {

			return vec2( float( i ) / float( N ), radicalInverse_VdC( i ) );

		}

		void main() {

			vec3 N = normalize( vWorldDirection );

			// For very low roughness, just sample the environment directly
			if ( roughness < 0.001 ) {

				gl_FragColor = vec4( textureLod( envMap, N, 0.0 ).rgb, 1.0 );
				return;

			}

			float alpha = roughness * roughness;
			float alpha2 = alpha * alpha;

			// Tangent space basis for VNDF sampling
			vec3 up = abs( N.z ) < 0.999 ? vec3( 0.0, 0.0, 1.0 ) : vec3( 1.0, 0.0, 0.0 );
			vec3 tangent = normalize( cross( up, N ) );
			vec3 bitangent = cross( N, tangent );

			vec3 prefilteredColor = vec3( 0.0 );
			float totalWeight = 0.0;

			for ( uint i = 0u; i < GGX_SAMPLES; i ++ ) {

				vec2 Xi = hammersley( i, GGX_SAMPLES );

				// With V = N, sample the reflected direction directly.
				float invQ = 1.0 / ( 1.0 - Xi.x + alpha2 * Xi.x );
				float NdotL = ( 1.0 - Xi.x - alpha2 * Xi.x ) * invQ;

				if ( NdotL > 0.0 ) {

					float phi = 2.0 * PI * Xi.y;
					float sinTheta = 2.0 * alpha * sqrt( Xi.x * ( 1.0 - Xi.x ) ) * invQ;
					vec3 L = N * NdotL + ( tangent * cos( phi ) + bitangent * sin( phi ) ) * sinTheta;

					// Match the source mip to the sample's solid angle. The terms
					// independent of the sample are precomputed in lodBias.
					float d = alpha2 * invQ;
					float lod = max( log2( d ) + lodBias, 0.0 );

					// Weight by NdotL for the split-sum approximation
					prefilteredColor += textureLod( envMap, L, lod ).rgb * NdotL;
					totalWeight += NdotL;

				}

			}

			gl_FragColor = vec4( prefilteredColor / totalWeight, 1.0 );

		}
	`)}function U0(){return Vr("PMREMGGXIntegration",{envMap:{value:null},roughness:{value:0},sourceLod:{value:0},sourceSize:{value:md}},`

		varying vec3 vWorldDirection;

		uniform samplerCube envMap;
		uniform float roughness;
		uniform float sourceLod;
		uniform int sourceSize;

		void main() {

			vec3 N = normalize( vWorldDirection );

			float alpha = roughness * roughness;
			float alpha2 = alpha * alpha;

			float texelSize = 2.0 / float( sourceSize );

			vec3 prefilteredColor = vec3( 0.0 );
			float totalWeight = 0.0;

			// Pair opposite texels: only the one in N's hemisphere contributes.
			for ( int face = 0; face < 3; face ++ ) {

				for ( int y = 0; y < sourceSize; y ++ ) {

					for ( int x = 0; x < sourceSize; x ++ ) {

						vec2 uv = ( vec2( x, y ) + 0.5 ) * texelSize - 1.0;
						vec3 texelDirection = face == 0 ? vec3( 1.0, uv ) : ( face == 1 ? vec3( uv.x, 1.0, uv.y ) : vec3( uv, 1.0 ) );

						float invDistance = inversesqrt( 1.0 + dot( uv, uv ) );
						float NdotL = dot( N, texelDirection );
						texelDirection *= NdotL < 0.0 ? - 1.0 : 1.0;
						NdotL = abs( NdotL ) * invDistance;

						// With V = N, NdotH squared is ( 1 + NdotL ) / 2. Common factors
						// in the GGX distribution and texel solid angle cancel when normalized.
						float d = 1.0 + alpha2 + ( alpha2 - 1.0 ) * NdotL;
						float weight = NdotL * invDistance * invDistance * invDistance / ( d * d );

						prefilteredColor += textureLod( envMap, texelDirection, sourceLod ).rgb * weight;
						totalWeight += weight;

					}

				}

			}

			gl_FragColor = vec4( prefilteredColor / totalWeight, 1.0 );

		}
	`)}function F0(){return Vr("PMREMSphericalGaussianBlur",{envMap:{value:null},sigma:{value:0}},`

		#define SAMPLES ${P0}
		#define GOLDEN_ANGLE 2.39996322973

		varying vec3 vWorldDirection;

		uniform samplerCube envMap;
		uniform float sigma;

		#include <common>

		void main() {

			vec3 outputDirection = normalize( vWorldDirection );

			vec3 up = abs( outputDirection.z ) < 0.999 ? vec3( 0.0, 0.0, 1.0 ) : vec3( 1.0, 0.0, 0.0 );
			vec3 tangent = normalize( cross( up, outputDirection ) );
			vec3 bitangent = cross( outputDirection, tangent );

			// Truncate the kernel at three standard deviations or at the antipode.
			float thetaMax = min( 3.0 * sigma, PI );
			float truncation = 1.0 - exp( - 0.5 * thetaMax * thetaMax / ( sigma * sigma ) );

			vec3 accumColor = vec3( 0.0 );
			float accumWeight = 0.0;

			for ( int i = 0; i < SAMPLES; i ++ ) {

				// Stratified inverse-CDF sampling of the Gaussian, placed on a golden-angle spiral.
				float stratum = ( float( i ) + 0.5 ) / float( SAMPLES );
				float theta = sigma * sqrt( - 2.0 * log( 1.0 - stratum * truncation ) );
				float phi = float( i ) * GOLDEN_ANGLE;

				vec3 offset = cos( phi ) * tangent + sin( phi ) * bitangent;
				vec3 sampleDirection = cos( theta ) * outputDirection + sin( theta ) * offset;

				// Correct the planar sample density to solid angle.
				float weight = sin( theta ) / theta;

				accumColor += weight * textureLod( envMap, sampleDirection, 0.0 ).rgb;
				accumWeight += weight;

			}

			gl_FragColor = vec4( accumColor / accumWeight, 1.0 );

		}
	`)}function qu(){return Vr("PMREMEquirectangularToCubemap",{envMap:{value:null}},`

		varying vec3 vWorldDirection;

		uniform sampler2D envMap;

		#include <common>

		void main() {

			// Average four subpixel samples to preserve small, bright features.
			vec3 direction = normalize( vWorldDirection );
			vec3 dx = dFdx( direction ) * 0.25;
			vec3 dy = dFdy( direction ) * 0.25;

			vec3 color = textureLod( envMap, equirectUv( normalize( direction - dx - dy ) ), 0.0 ).rgb;
			color += textureLod( envMap, equirectUv( normalize( direction + dx - dy ) ), 0.0 ).rgb;
			color += textureLod( envMap, equirectUv( normalize( direction - dx + dy ) ), 0.0 ).rgb;
			color += textureLod( envMap, equirectUv( normalize( direction + dx + dy ) ), 0.0 ).rgb;
			gl_FragColor = vec4( color * 0.25, 1.0 );

		}
	`)}function Yu(){return Vr("PMREMCubemapToCubemap",{envMap:{value:null},flipEnvMap:{value:-1}},`

		varying vec3 vWorldDirection;

		uniform samplerCube envMap;
		uniform float flipEnvMap;

		void main() {

			gl_FragColor = vec4( textureCube( envMap, vec3( flipEnvMap * vWorldDirection.x, vWorldDirection.yz ) ).rgb, 1.0 );

		}
	`)}function O0(i){let t=new WeakMap,e=new WeakMap,n=null;function s(u,m=!1){return u==null?null:m?a(u):r(u)}function r(u){if(u&&u.isTexture){let m=u.mapping;if(m===io||m===so)if(t.has(u)){let p=t.get(u).texture;return o(p,u.mapping)}else{let p=u.image;if(p&&p.height>0){let x=new zr(p.height);return x.fromEquirectangularTexture(i,u),t.set(u,x),u.addEventListener("dispose",c),o(x.texture,u.mapping)}else return null}}return u}function a(u){if(u&&u.isTexture&&u.isPMREMTexture!==!0){let m=u.mapping,p=m===io||m===so,x=m===$i||m===Is;if(p||x){let f=e.get(u),_=f!==void 0?f.texture.pmremVersion:0;if(u.isRenderTargetTexture&&u.pmremVersion!==_)return n===null&&(n=new Ns(i)),f=p?n.fromEquirectangular(u,f):n.fromCubemap(u,f),f.texture.pmremVersion=u.pmremVersion,e.set(u,f),f.texture;if(f!==void 0)return f.texture;{let y=u.image;return p&&y&&y.height>0||x&&y&&l(y)?(n===null&&(n=new Ns(i)),f=p?n.fromEquirectangular(u):n.fromCubemap(u),f.texture.pmremVersion=u.pmremVersion,e.set(u,f),u.addEventListener("dispose",h),f.texture):null}}}return u}function o(u,m){return m===io?u.mapping=$i:m===so&&(u.mapping=Is),u}function l(u){let m=0,p=6;for(let x=0;x<p;x++)u[x]!==void 0&&m++;return m===p}function c(u){let m=u.target;m.removeEventListener("dispose",c);let p=t.get(m);p!==void 0&&(t.delete(m),p.dispose())}function h(u){let m=u.target;m.removeEventListener("dispose",h);let p=e.get(m);p!==void 0&&(e.delete(m),p.dispose())}function d(){t=new WeakMap,e=new WeakMap,n!==null&&(n.dispose(),n=null)}return{get:s,dispose:d}}function B0(i){let t={};function e(n){if(t[n]!==void 0)return t[n];let s=i.getExtension(n);return t[n]=s,s}return{has:function(n){return e(n)!==null},init:function(){e("EXT_color_buffer_float"),e("WEBGL_clip_cull_distance"),e("OES_texture_float_linear"),e("EXT_color_buffer_half_float"),e("WEBGL_multisampled_render_to_texture"),e("WEBGL_render_shared_exponent")},get:function(n){let s=e(n);return s===null&&Js("WebGLRenderer: "+n+" extension not supported."),s}}}function k0(i,t,e,n){let s={},r=new WeakMap,a=new FinalizationRegistry(p=>delete s[p]);function o(p){l(p.target)}function l(p){p.index!==null&&t.remove(p.index);for(let f in p.attributes)t.remove(p.attributes[f]);p.removeEventListener("dispose",o),delete s[p.id],a.unregister(p);let x=r.get(p);x&&(t.remove(x),r.delete(p)),n.releaseStatesOfGeometry(p),p.isInstancedBufferGeometry===!0&&delete p._maxInstanceCount,e.memory.geometries--}function c(p,x){return s[x.id]!==void 0||(x.addEventListener("dispose",o),s[x.id]=new WeakRef(x),a.register(x,x.id,x),e.memory.geometries++),x}function h(p){let x=p.attributes;for(let f in x)t.update(x[f],i.ARRAY_BUFFER)}function d(p){let x=p.index,f=p.attributes.position,_=0;if(f===void 0)return;let y=x!==null?x.array.length:f.array.length/3-1,w=f.count>=65535?rr:sr,M=new w(Math.ceil(y/3)*6,1),A=M.array;if(x!==null){let v=x.array;_=x.version;for(let b=0,D=0;b<y;b+=3){let E=v[b+0],P=v[b+1],I=v[b+2];A[D++]=E,A[D++]=P,A[D++]=P,A[D++]=I,A[D++]=I,A[D++]=E}}else{_=f.version;for(let v=0,b=0;v<y;v+=3){let D=v+0,E=v+1,P=v+2;A[b++]=D,A[b++]=E,A[b++]=E,A[b++]=P,A[b++]=P,A[b++]=D}}M.version=_;let C=r.get(p);C&&t.remove(C),r.set(p,M)}function u(p){let x=r.get(p);if(x){let f=p.index;f!==null&&x.version<f.version&&d(p)}else d(p);return r.get(p)}function m(){for(let p in s){let x=s[p].deref();x!==void 0&&l(x)}}return{get:c,update:h,getWireframeAttribute:u,dispose:m}}function z0(i,t,e){let n;function s(d){n=d}let r,a;function o(d){r=d.type,a=d.bytesPerElement}function l(d,u){i.drawElements(n,u,r,d*a),e.update(u,n,1)}function c(d,u,m){m!==0&&(i.drawElementsInstanced(n,u,r,d*a,m),e.update(u,n,m))}function h(d,u,m){if(m===0)return;t.get("WEBGL_multi_draw").multiDrawElementsWEBGL(n,u,0,r,d,0,m);let x=0;for(let f=0;f<m;f++)x+=u[f];e.update(x,n,1)}this.setMode=s,this.setIndex=o,this.render=l,this.renderInstances=c,this.renderMultiDraw=h}function V0(i){let t={geometries:0,textures:0},e={frame:0,calls:0,triangles:0,points:0,lines:0};function n(r,a,o){switch(e.calls++,a){case i.TRIANGLES:e.triangles+=o*(r/3);break;case i.LINES:e.lines+=o*(r/2);break;case i.LINE_STRIP:e.lines+=o*(r-1);break;case i.LINE_LOOP:e.lines+=o*r;break;case i.POINTS:e.points+=o*r;break;default:zt("WebGLInfo: Unknown draw mode:",a);break}}function s(){e.calls=0,e.triangles=0,e.points=0,e.lines=0}return{memory:t,render:e,programs:null,autoReset:!0,reset:s,update:n}}function H0(i,t,e){let n=new WeakMap,s=new re;function r(a,o,l){let c=a.morphTargetInfluences,h=o.morphAttributes.position||o.morphAttributes.normal||o.morphAttributes.color,d=h!==void 0?h.length:0,u=n.get(o);if(u===void 0||u.count!==d){let D=function(){v.dispose(),n.delete(o),o.removeEventListener("dispose",D)};u!==void 0&&u.texture.dispose();let m=o.morphAttributes.position!==void 0,p=o.morphAttributes.normal!==void 0,x=o.morphAttributes.color!==void 0,f=o.morphAttributes.position||[],_=o.morphAttributes.normal||[],y=o.morphAttributes.color||[],w=0;m===!0&&(w=1),p===!0&&(w=2),x===!0&&(w=3);let M=o.attributes.position.count*w,A=1;M>t.maxTextureSize&&(A=Math.ceil(M/t.maxTextureSize),M=t.maxTextureSize);let C=new Float32Array(M*A*4*d),v=new ir(C,M,A,d);v.type=yn,v.needsUpdate=!0;let b=w*4;for(let E=0;E<d;E++){let P=f[E],I=_[E],F=y[E],L=M*A*4*E;for(let V=0;V<P.count;V++){let G=V*b;m===!0&&(s.fromBufferAttribute(P,V),C[L+G+0]=s.x,C[L+G+1]=s.y,C[L+G+2]=s.z,C[L+G+3]=0),p===!0&&(s.fromBufferAttribute(I,V),C[L+G+4]=s.x,C[L+G+5]=s.y,C[L+G+6]=s.z,C[L+G+7]=0),x===!0&&(s.fromBufferAttribute(F,V),C[L+G+8]=s.x,C[L+G+9]=s.y,C[L+G+10]=s.z,C[L+G+11]=F.itemSize===4?s.w:1)}}u={count:d,texture:v,size:new Ft(M,A)},n.set(o,u),o.addEventListener("dispose",D)}if(a.isInstancedMesh===!0&&a.morphTexture!==null)l.getUniforms().setValue(i,"morphTexture",a.morphTexture,e);else{let m=0;for(let x=0;x<c.length;x++)m+=c[x];let p=o.morphTargetsRelative?1:1-m;l.getUniforms().setValue(i,"morphTargetBaseInfluence",p),l.getUniforms().setValue(i,"morphTargetInfluences",c)}l.getUniforms().setValue(i,"morphTargetsTexture",u.texture,e),l.getUniforms().setValue(i,"morphTargetsTextureSize",u.size)}return{update:r}}function G0(i,t,e,n,s){let r=new WeakMap;function a(c){let h=s.render.frame,d=c.geometry,u=t.get(c,d);if(r.get(u)!==h&&(t.update(u),r.set(u,h)),c.isInstancedMesh&&(c.hasEventListener("dispose",l)===!1&&c.addEventListener("dispose",l),r.get(c)!==h&&(e.update(c.instanceMatrix,i.ARRAY_BUFFER),c.instanceColor!==null&&e.update(c.instanceColor,i.ARRAY_BUFFER),r.set(c,h))),c.isSkinnedMesh){let m=c.skeleton;r.get(m)!==h&&(m.update(),r.set(m,h))}return u}function o(){r=new WeakMap}function l(c){let h=c.target;h.removeEventListener("dispose",l),n.releaseStatesOfObject(h),e.remove(h.instanceMatrix),h.instanceColor!==null&&e.remove(h.instanceColor)}return{update:a,dispose:o}}var W0={[nc]:"LINEAR_TONE_MAPPING",[ic]:"REINHARD_TONE_MAPPING",[sc]:"CINEON_TONE_MAPPING",[rc]:"ACES_FILMIC_TONE_MAPPING",[oc]:"AGX_TONE_MAPPING",[Cr]:"NEUTRAL_TONE_MAPPING",[ac]:"CUSTOM_TONE_MAPPING"};function $0(i,t,e,n,s,r){let a=new dn(t,e,{type:i,depthBuffer:s,stencilBuffer:r,samples:n?4:0,storeMultisampledDepthBuffer:!1,storeMultisampledStencilBuffer:!1,resolveDepthBuffer:!1,resolveStencilBuffer:!1}),o=null,l=null,c=null,h=new ke;h.setAttribute("position",new Pe([-1,3,0,-1,-1,0,3,-1,0],3)),h.setAttribute("uv",new Pe([0,2,0,0,2,0],2));let d=new Ha({uniforms:{tDiffuse:{value:null}},vertexShader:`
			precision highp float;

			uniform mat4 modelViewMatrix;
			uniform mat4 projectionMatrix;

			attribute vec3 position;
			attribute vec2 uv;

			varying vec2 vUv;

			void main() {
				vUv = uv;
				gl_Position = projectionMatrix * modelViewMatrix * vec4( position, 1.0 );
			}`,fragmentShader:`
			precision highp float;

			uniform sampler2D tDiffuse;

			varying vec2 vUv;

			#include <tonemapping_pars_fragment>
			#include <colorspace_pars_fragment>

			void main() {
				gl_FragColor = texture2D( tDiffuse, vUv );

				#ifdef LINEAR_TONE_MAPPING
					gl_FragColor.rgb = LinearToneMapping( gl_FragColor.rgb );
				#elif defined( REINHARD_TONE_MAPPING )
					gl_FragColor.rgb = ReinhardToneMapping( gl_FragColor.rgb );
				#elif defined( CINEON_TONE_MAPPING )
					gl_FragColor.rgb = CineonToneMapping( gl_FragColor.rgb );
				#elif defined( ACES_FILMIC_TONE_MAPPING )
					gl_FragColor.rgb = ACESFilmicToneMapping( gl_FragColor.rgb );
				#elif defined( AGX_TONE_MAPPING )
					gl_FragColor.rgb = AgXToneMapping( gl_FragColor.rgb );
				#elif defined( NEUTRAL_TONE_MAPPING )
					gl_FragColor.rgb = NeutralToneMapping( gl_FragColor.rgb );
				#elif defined( CUSTOM_TONE_MAPPING )
					gl_FragColor.rgb = CustomToneMapping( gl_FragColor.rgb );
				#endif

				#ifdef SRGB_TRANSFER
					gl_FragColor = sRGBTransferOETF( gl_FragColor );
				#endif
			}`,depthTest:!1,depthWrite:!1}),u=new xe(h,d),m=new br(-1,1,1,-1,0,1),p=null,x=null,f=!1,_,y=null,w=[],M=!1;this.setSize=function(A,C){a.setSize(A,C),o!==null&&o.setSize(A,C),l!==null&&l.setSize(A,C);for(let v=0;v<w.length;v++){let b=w[v];b.setSize&&b.setSize(A,C)}},this.setEffects=function(A){w=A,M=w.length>0&&w[0].isRenderPass===!0;let C=a.width,v=a.height;w.length>0&&o===null&&(o=new dn(C,v,{type:Dn,depthBuffer:!1,stencilBuffer:!1}),l=new dn(C,v,{type:Dn,depthBuffer:!1,stencilBuffer:!1}));let b=s===!0&&w.some(D=>D.needsDepthTexture===!0);b!==(a.depthTexture!==null)&&(b===!0&&c===null&&(c=new ii(C,v),r===!0&&(c.format=ri,c.type=Xi)),a.dispose(),a.depthTexture=b?c:null,a.resolveDepthBuffer=b,a.storeMultisampledDepthBuffer=b);for(let D=0;D<w.length;D++){let E=w[D];E.setSize&&E.setSize(C,v),b&&E.needsDepthTexture===!0&&E.setDepthTexture&&E.setDepthTexture(c)}},this.begin=function(A,C){if(f||A.toneMapping===Vn&&w.length===0)return!1;if(y=C,C!==null){let v=C.width,b=C.height;(a.width!==v||a.height!==b)&&this.setSize(v,b)}return M===!1&&A.setRenderTarget(a),_=A.toneMapping,A.toneMapping=Vn,!0},this.hasRenderPass=function(){return M},this.end=function(A,C){A.toneMapping=_,f=!0;let v=a,b=o;for(let D=0;D<w.length;D++){let E=w[D];E.enabled!==!1&&(E.render(A,b,v,C),E.needsSwap!==!1&&(v=b,b=b===o?l:o))}if(p!==A.outputColorSpace||x!==A.toneMapping){p=A.outputColorSpace,x=A.toneMapping,d.defines={},Zt.getTransfer(p)===se&&(d.defines.SRGB_TRANSFER="");let D=W0[x];D&&(d.defines[D]=""),d.needsUpdate=!0}d.uniforms.tDiffuse.value=v.texture,A.setRenderTarget(y),A.render(u,m),y=null,f=!1},this.isCompositing=function(){return f},this.dispose=function(){a.dispose(),o!==null&&o.dispose(),l!==null&&l.dispose(),h.dispose(),d.dispose()}}var gd=new rn,_d=new ii(1,1),xd=new ur(1),vd=new ir,yd=new Fa,bd=new hr,Zu=[],Ju=[],ju=new Float32Array(16),Ku=new Float32Array(9),Qu=new Float32Array(4);function Us(i,t,e){let n=i[0];if(n<=0||n>0)return i;let s=t*e,r=Zu[s];if(r===void 0&&(r=new Float32Array(s),Zu[s]=r),t!==0){n.toArray(r,0);for(let a=1,o=0;a!==t;++a)o+=e,i[a].toArray(r,o)}return r}function Le(i,t){if(i.length!==t.length)return!1;for(let e=0,n=i.length;e<n;e++)if(i[e]!==t[e])return!1;return!0}function De(i,t){for(let e=0,n=t.length;e<n;e++)i[e]=t[e]}function Yo(i,t){let e=Ju[t];e===void 0&&(e=new Int32Array(t),Ju[t]=e);for(let n=0;n!==t;++n)e[n]=i.allocateTextureUnit();return e}function X0(i,t){let e=this.cache;e[0]!==t&&(i.uniform1f(this.addr,t),e[0]=t)}function q0(i,t){let e=this.cache;if(t.x!==void 0)(e[0]!==t.x||e[1]!==t.y)&&(i.uniform2f(this.addr,t.x,t.y),e[0]=t.x,e[1]=t.y);else{if(Le(e,t))return;i.uniform2fv(this.addr,t),De(e,t)}}function Y0(i,t){let e=this.cache;if(t.x!==void 0)(e[0]!==t.x||e[1]!==t.y||e[2]!==t.z)&&(i.uniform3f(this.addr,t.x,t.y,t.z),e[0]=t.x,e[1]=t.y,e[2]=t.z);else if(t.r!==void 0)(e[0]!==t.r||e[1]!==t.g||e[2]!==t.b)&&(i.uniform3f(this.addr,t.r,t.g,t.b),e[0]=t.r,e[1]=t.g,e[2]=t.b);else{if(Le(e,t))return;i.uniform3fv(this.addr,t),De(e,t)}}function Z0(i,t){let e=this.cache;if(t.x!==void 0)(e[0]!==t.x||e[1]!==t.y||e[2]!==t.z||e[3]!==t.w)&&(i.uniform4f(this.addr,t.x,t.y,t.z,t.w),e[0]=t.x,e[1]=t.y,e[2]=t.z,e[3]=t.w);else{if(Le(e,t))return;i.uniform4fv(this.addr,t),De(e,t)}}function J0(i,t){let e=this.cache,n=t.elements;if(n===void 0){if(Le(e,t))return;i.uniformMatrix2fv(this.addr,!1,t),De(e,t)}else{if(Le(e,n))return;Qu.set(n),i.uniformMatrix2fv(this.addr,!1,Qu),De(e,n)}}function j0(i,t){let e=this.cache,n=t.elements;if(n===void 0){if(Le(e,t))return;i.uniformMatrix3fv(this.addr,!1,t),De(e,t)}else{if(Le(e,n))return;Ku.set(n),i.uniformMatrix3fv(this.addr,!1,Ku),De(e,n)}}function K0(i,t){let e=this.cache,n=t.elements;if(n===void 0){if(Le(e,t))return;i.uniformMatrix4fv(this.addr,!1,t),De(e,t)}else{if(Le(e,n))return;ju.set(n),i.uniformMatrix4fv(this.addr,!1,ju),De(e,n)}}function Q0(i,t){let e=this.cache;e[0]!==t&&(i.uniform1i(this.addr,t),e[0]=t)}function t_(i,t){let e=this.cache;if(t.x!==void 0)(e[0]!==t.x||e[1]!==t.y)&&(i.uniform2i(this.addr,t.x,t.y),e[0]=t.x,e[1]=t.y);else{if(Le(e,t))return;i.uniform2iv(this.addr,t),De(e,t)}}function e_(i,t){let e=this.cache;if(t.x!==void 0)(e[0]!==t.x||e[1]!==t.y||e[2]!==t.z)&&(i.uniform3i(this.addr,t.x,t.y,t.z),e[0]=t.x,e[1]=t.y,e[2]=t.z);else{if(Le(e,t))return;i.uniform3iv(this.addr,t),De(e,t)}}function n_(i,t){let e=this.cache;if(t.x!==void 0)(e[0]!==t.x||e[1]!==t.y||e[2]!==t.z||e[3]!==t.w)&&(i.uniform4i(this.addr,t.x,t.y,t.z,t.w),e[0]=t.x,e[1]=t.y,e[2]=t.z,e[3]=t.w);else{if(Le(e,t))return;i.uniform4iv(this.addr,t),De(e,t)}}function i_(i,t){let e=this.cache;e[0]!==t&&(i.uniform1ui(this.addr,t),e[0]=t)}function s_(i,t){let e=this.cache;if(t.x!==void 0)(e[0]!==t.x||e[1]!==t.y)&&(i.uniform2ui(this.addr,t.x,t.y),e[0]=t.x,e[1]=t.y);else{if(Le(e,t))return;i.uniform2uiv(this.addr,t),De(e,t)}}function r_(i,t){let e=this.cache;if(t.x!==void 0)(e[0]!==t.x||e[1]!==t.y||e[2]!==t.z)&&(i.uniform3ui(this.addr,t.x,t.y,t.z),e[0]=t.x,e[1]=t.y,e[2]=t.z);else{if(Le(e,t))return;i.uniform3uiv(this.addr,t),De(e,t)}}function a_(i,t){let e=this.cache;if(t.x!==void 0)(e[0]!==t.x||e[1]!==t.y||e[2]!==t.z||e[3]!==t.w)&&(i.uniform4ui(this.addr,t.x,t.y,t.z,t.w),e[0]=t.x,e[1]=t.y,e[2]=t.z,e[3]=t.w);else{if(Le(e,t))return;i.uniform4uiv(this.addr,t),De(e,t)}}function Zo(i){return i.version===0&&(i.compareFunction=_c,i.needsUpdate=!0),i}function o_(i,t,e){let n=this.cache,s=e.allocateTextureUnit();n[0]!==s&&(i.uniform1i(this.addr,s),n[0]=s);let r;this.type===i.SAMPLER_2D_SHADOW?r=Zo(_d):r=gd,e.setTexture2D(t||r,s)}function l_(i,t,e){let n=this.cache,s=e.allocateTextureUnit();n[0]!==s&&(i.uniform1i(this.addr,s),n[0]=s),e.setTexture3D(t||yd,s)}function c_(i,t,e){let n=this.cache,s=e.allocateTextureUnit();n[0]!==s&&(i.uniform1i(this.addr,s),n[0]=s);let r;this.type===i.SAMPLER_CUBE_SHADOW?r=Zo(xd):r=bd,e.setTextureCube(t||r,s)}function h_(i,t,e){let n=this.cache,s=e.allocateTextureUnit();n[0]!==s&&(i.uniform1i(this.addr,s),n[0]=s),e.setTexture2DArray(t||vd,s)}function u_(i){switch(i){case 5126:return X0;case 35664:return q0;case 35665:return Y0;case 35666:return Z0;case 35674:return J0;case 35675:return j0;case 35676:return K0;case 5124:case 35670:return Q0;case 35667:case 35671:return t_;case 35668:case 35672:return e_;case 35669:case 35673:return n_;case 5125:return i_;case 36294:return s_;case 36295:return r_;case 36296:return a_;case 35678:case 36198:case 36298:case 36306:case 35682:return o_;case 35679:case 36299:case 36307:return l_;case 35680:case 36300:case 36308:case 36293:return c_;case 36289:case 36303:case 36311:case 36292:return h_}}function d_(i,t){i.uniform1fv(this.addr,t)}function f_(i,t){let e=Us(t,this.size,2);i.uniform2fv(this.addr,e)}function p_(i,t){let e=Us(t,this.size,3);i.uniform3fv(this.addr,e)}function m_(i,t){let e=Us(t,this.size,4);i.uniform4fv(this.addr,e)}function g_(i,t){let e=Us(t,this.size,4);i.uniformMatrix2fv(this.addr,!1,e)}function __(i,t){let e=Us(t,this.size,9);i.uniformMatrix3fv(this.addr,!1,e)}function x_(i,t){let e=Us(t,this.size,16);i.uniformMatrix4fv(this.addr,!1,e)}function v_(i,t){i.uniform1iv(this.addr,t)}function y_(i,t){i.uniform2iv(this.addr,t)}function b_(i,t){i.uniform3iv(this.addr,t)}function S_(i,t){i.uniform4iv(this.addr,t)}function M_(i,t){i.uniform1uiv(this.addr,t)}function w_(i,t){i.uniform2uiv(this.addr,t)}function E_(i,t){i.uniform3uiv(this.addr,t)}function A_(i,t){i.uniform4uiv(this.addr,t)}function T_(i,t,e){let n=this.cache,s=t.length,r=Yo(e,s);Le(n,r)||(i.uniform1iv(this.addr,r),De(n,r));let a;this.type===i.SAMPLER_2D_SHADOW?a=Zo(_d):a=gd;for(let o=0;o!==s;++o)e.setTexture2D(t[o]||a,r[o])}function C_(i,t,e){let n=this.cache,s=t.length,r=Yo(e,s);Le(n,r)||(i.uniform1iv(this.addr,r),De(n,r));for(let a=0;a!==s;++a)e.setTexture3D(t[a]||yd,r[a])}function R_(i,t,e){let n=this.cache,s=t.length,r=Yo(e,s);Le(n,r)||(i.uniform1iv(this.addr,r),De(n,r));let a;this.type===i.SAMPLER_CUBE_SHADOW?a=Zo(xd):a=bd;for(let o=0;o!==s;++o)e.setTextureCube(t[o]||a,r[o])}function P_(i,t,e){let n=this.cache,s=t.length,r=Yo(e,s);Le(n,r)||(i.uniform1iv(this.addr,r),De(n,r));for(let a=0;a!==s;++a)e.setTexture2DArray(t[a]||vd,r[a])}function I_(i){switch(i){case 5126:return d_;case 35664:return f_;case 35665:return p_;case 35666:return m_;case 35674:return g_;case 35675:return __;case 35676:return x_;case 5124:case 35670:return v_;case 35667:case 35671:return y_;case 35668:case 35672:return b_;case 35669:case 35673:return S_;case 5125:return M_;case 36294:return w_;case 36295:return E_;case 36296:return A_;case 35678:case 36198:case 36298:case 36306:case 35682:return T_;case 35679:case 36299:case 36307:return C_;case 35680:case 36300:case 36308:case 36293:return R_;case 36289:case 36303:case 36311:case 36292:return P_}}var Pc=class{constructor(t,e,n){this.id=t,this.addr=n,this.cache=[],this.type=e.type,this.setValue=u_(e.type)}},Ic=class{constructor(t,e,n){this.id=t,this.addr=n,this.cache=[],this.type=e.type,this.size=e.size,this.setValue=I_(e.type)}},Lc=class{constructor(t){this.id=t,this.seq=[],this.map={}}setValue(t,e,n){let s=this.seq;for(let r=0,a=s.length;r!==a;++r){let o=s[r];o.setValue(t,e[o.id],n)}}},Cc=/(\w+)(\])?(\[|\.)?/g;function td(i,t){i.seq.push(t),i.map[t.id]=t}function L_(i,t,e){let n=i.name,s=n.length;for(Cc.lastIndex=0;;){let r=Cc.exec(n),a=Cc.lastIndex,o=r[1],l=r[2]==="]",c=r[3];if(l&&(o=o|0),c===void 0||c==="["&&a+2===s){td(e,c===void 0?new Pc(o,i,t):new Ic(o,i,t));break}else{let d=e.map[o];d===void 0&&(d=new Lc(o),td(e,d)),e=d}}}var Ds=class{constructor(t,e){this.seq=[],this.map={};let n=t.getProgramParameter(e,t.ACTIVE_UNIFORMS);for(let a=0;a<n;++a){let o=t.getActiveUniform(e,a),l=t.getUniformLocation(e,o.name);L_(o,l,this)}let s=[],r=[];for(let a of this.seq)a.type===t.SAMPLER_2D_SHADOW||a.type===t.SAMPLER_CUBE_SHADOW||a.type===t.SAMPLER_2D_ARRAY_SHADOW?s.push(a):r.push(a);s.length>0&&(this.seq=s.concat(r))}setValue(t,e,n,s){let r=this.map[e];r!==void 0&&r.setValue(t,n,s)}setOptional(t,e,n){let s=e[n];s!==void 0&&this.setValue(t,n,s)}static upload(t,e,n,s){for(let r=0,a=e.length;r!==a;++r){let o=e[r],l=n[o.id];l.needsUpdate!==!1&&o.setValue(t,l.value,s)}}static seqWithValue(t,e){let n=[];for(let s=0,r=t.length;s!==r;++s){let a=t[s];a.id in e&&n.push(a)}return n}};function ed(i,t,e){let n=i.createShader(t);return i.shaderSource(n,e),i.compileShader(n),n}var D_=37297,N_=0;function U_(i,t){let e=i.split(`
`),n=[],s=Math.max(t-6,0),r=Math.min(t+6,e.length);for(let a=s;a<r;a++){let o=a+1;n.push(`${o===t?">":" "} ${o}: ${e[a]}`)}return n.join(`
`)}var nd=new Vt;function F_(i){Zt._getMatrix(nd,Zt.workingColorSpace,i);let t=`mat3( ${nd.elements.map(e=>e.toFixed(4))} )`;switch(Zt.getTransfer(i)){case tr:return[t,"LinearTransferOETF"];case se:return[t,"sRGBTransferOETF"];default:return Ut("WebGLProgram: Unsupported color space: ",i),[t,"LinearTransferOETF"]}}function id(i,t,e){let n=i.getShaderParameter(t,i.COMPILE_STATUS),r=(i.getShaderInfoLog(t)||"").trim();if(n&&r==="")return"";let a=/ERROR: 0:(\d+)/.exec(r);if(a){let o=parseInt(a[1]);return e.toUpperCase()+`

`+r+`

`+U_(i.getShaderSource(t),o)}else return r}function O_(i,t){let e=F_(t);return[`vec4 ${i}( vec4 value ) {`,`	return ${e[1]}( vec4( ${e[0]} * value.rgb, value.a ) );`,"}"].join(`
`)}var B_={[nc]:"Linear",[ic]:"Reinhard",[sc]:"Cineon",[rc]:"ACESFilmic",[oc]:"AgX",[Cr]:"Neutral",[ac]:"Custom"};function k_(i,t){let e=B_[t];return e===void 0?(Ut("WebGLProgram: Unsupported toneMapping:",t),"vec3 "+i+"( vec3 color ) { return LinearToneMapping( color ); }"):"vec3 "+i+"( vec3 color ) { return "+e+"ToneMapping( color ); }"}var Xo=new O;function z_(){Zt.getLuminanceCoefficients(Xo);let i=Xo.x.toFixed(4),t=Xo.y.toFixed(4),e=Xo.z.toFixed(4);return["float luminance( const in vec3 rgb ) {",`	const vec3 weights = vec3( ${i}, ${t}, ${e} );`,"	return dot( weights, rgb );","}"].join(`
`)}function V_(i){return[i.extensionClipCullDistance?"#extension GL_ANGLE_clip_cull_distance : require":"",i.extensionMultiDraw?"#extension GL_ANGLE_multi_draw : require":""].filter(kr).join(`
`)}function H_(i){let t=[];for(let e in i){let n=i[e];n!==!1&&t.push("#define "+e+" "+n)}return t.join(`
`)}function G_(i,t){let e={},n=i.getProgramParameter(t,i.ACTIVE_ATTRIBUTES);for(let s=0;s<n;s++){let r=i.getActiveAttrib(t,s),a=r.name,o=1;r.type===i.FLOAT_MAT2&&(o=2),r.type===i.FLOAT_MAT3&&(o=3),r.type===i.FLOAT_MAT4&&(o=4),e[a]={type:r.type,location:i.getAttribLocation(t,a),locationSize:o}}return e}function kr(i){return i!==""}function sd(i,t){let e=t.numSpotLightShadows+t.numSpotLightMaps-t.numSpotLightShadowsWithMaps;return i.replace(/NUM_SUN_LIGHTS/g,t.numSunLights).replace(/NUM_DIR_LIGHTS/g,t.numDirLights).replace(/NUM_SPOT_LIGHTS/g,t.numSpotLights).replace(/NUM_SPOT_LIGHT_MAPS/g,t.numSpotLightMaps).replace(/NUM_SPOT_LIGHT_COORDS/g,e).replace(/NUM_RECT_AREA_LIGHTS/g,t.numRectAreaLights).replace(/NUM_POINT_LIGHTS/g,t.numPointLights).replace(/NUM_HEMI_LIGHTS/g,t.numHemiLights).replace(/NUM_SUN_LIGHT_SHADOWS/g,t.numSunLightShadows).replace(/NUM_DIR_LIGHT_SHADOWS/g,t.numDirLightShadows).replace(/NUM_SPOT_LIGHT_SHADOWS_WITH_MAPS/g,t.numSpotLightShadowsWithMaps).replace(/NUM_SPOT_LIGHT_SHADOWS/g,t.numSpotLightShadows).replace(/NUM_POINT_LIGHT_SHADOWS/g,t.numPointLightShadows).replace(/NUM_LIGHT_PROBE_GRIDS/g,t.numLightProbeGrids)}function rd(i,t){return i.replace(/NUM_CLIPPING_PLANES/g,t.numClippingPlanes).replace(/UNION_CLIPPING_PLANES/g,t.numClippingPlanes-t.numClipIntersection)}var W_=/^[ \t]*#include +<([\w\d./]+)>/gm;function Dc(i){return i.replace(W_,$_)}function $_(i,t){let e=$t[t];if(e===void 0)throw new Error("THREE.WebGLProgram: Can not resolve #include <"+t+">");return Dc(e)}var X_=/#pragma unroll_loop_start\s+for\s*\(\s*int\s+i\s*=\s*(\d+)\s*;\s*i\s*<\s*(\d+)\s*;\s*i\s*\+\+\s*\)\s*{([\s\S]+?)}\s+#pragma unroll_loop_end/g;function ad(i){return i.replace(X_,q_)}function q_(i,t,e,n){let s="";for(let r=parseInt(t);r<parseInt(e);r++)s+=n.replace(/\[\s*i\s*\]/g,"[ "+r+" ]").replace(/UNROLLED_LOOP_INDEX/g,r);return s}function od(i){let t=`precision ${i.precision} float;
	precision ${i.precision} int;
	precision ${i.precision} sampler2D;
	precision ${i.precision} samplerCube;
	precision ${i.precision} sampler3D;
	precision ${i.precision} sampler2DArray;
	precision ${i.precision} sampler2DShadow;
	precision ${i.precision} samplerCubeShadow;
	precision ${i.precision} sampler2DArrayShadow;
	precision ${i.precision} isampler2D;
	precision ${i.precision} isampler3D;
	precision ${i.precision} isamplerCube;
	precision ${i.precision} isampler2DArray;
	precision ${i.precision} usampler2D;
	precision ${i.precision} usampler3D;
	precision ${i.precision} usamplerCube;
	precision ${i.precision} usampler2DArray;
	`;return i.precision==="highp"?t+=`
#define HIGH_PRECISION`:i.precision==="mediump"?t+=`
#define MEDIUM_PRECISION`:i.precision==="lowp"&&(t+=`
#define LOW_PRECISION`),t}var Y_={[Tr]:"SHADOWMAP_TYPE_PCF",[Rs]:"SHADOWMAP_TYPE_VSM"};function Z_(i){return Y_[i.shadowMapType]||"SHADOWMAP_TYPE_BASIC"}var J_={[Is]:"ENVMAP_MODE_REFRACTION"};function j_(i){return i.envMap===!1?"ENVMAP_MODE_REFLECTION":J_[i.envMapMode]||"ENVMAP_MODE_REFLECTION"}var K_={[no]:"ENVMAP_BLENDING_MULTIPLY",[Tu]:"ENVMAP_BLENDING_MIX",[Cu]:"ENVMAP_BLENDING_ADD"};function Q_(i){return i.envMap===!1?"ENVMAP_BLENDING_NONE":K_[i.combine]||"ENVMAP_BLENDING_NONE"}function tx(i,t,e,n){let s=i.getContext(),r=e.defines,a=e.vertexShader,o=e.fragmentShader,l=Z_(e),c=e.envMapPMREM===!0?"ENVMAP_TYPE_PMREM":"ENVMAP_TYPE_CUBE",h=j_(e),d=Q_(e),u=V_(e),m=H_(r),p=s.createProgram(),x,f,_=e.glslVersion?"#version "+e.glslVersion+`
`:"";e.isRawShaderMaterial?(x=["#define SHADER_TYPE "+e.shaderType,"#define SHADER_NAME "+e.shaderName,m].filter(kr).join(`
`),x.length>0&&(x+=`
`),f=["#define SHADER_TYPE "+e.shaderType,"#define SHADER_NAME "+e.shaderName,m].filter(kr).join(`
`),f.length>0&&(f+=`
`)):(x=[od(e),"#define SHADER_TYPE "+e.shaderType,"#define SHADER_NAME "+e.shaderName,m,e.extensionClipCullDistance?"#define USE_CLIP_DISTANCE":"",e.batching?"#define USE_BATCHING":"",e.batchingColor?"#define USE_BATCHING_COLOR":"",e.instancing?"#define USE_INSTANCING":"",e.instancingColor?"#define USE_INSTANCING_COLOR":"",e.instancingMorph?"#define USE_INSTANCING_MORPH":"",e.useFog&&e.fog?"#define USE_FOG":"",e.useFog&&e.fogExp2?"#define FOG_EXP2":"",e.map?"#define USE_MAP":"",e.envMap?"#define USE_ENVMAP":"",e.envMap?"#define "+h:"",e.lightMap?"#define USE_LIGHTMAP":"",e.aoMap?"#define USE_AOMAP":"",e.bumpMap?"#define USE_BUMPMAP":"",e.normalMap?"#define USE_NORMALMAP":"",e.normalMapObjectSpace?"#define USE_NORMALMAP_OBJECTSPACE":"",e.normalMapTangentSpace?"#define USE_NORMALMAP_TANGENTSPACE":"",e.displacementMap?"#define USE_DISPLACEMENTMAP":"",e.emissiveMap?"#define USE_EMISSIVEMAP":"",e.anisotropy?"#define USE_ANISOTROPY":"",e.anisotropyMap?"#define USE_ANISOTROPYMAP":"",e.clearcoatMap?"#define USE_CLEARCOATMAP":"",e.clearcoatRoughnessMap?"#define USE_CLEARCOAT_ROUGHNESSMAP":"",e.clearcoatNormalMap?"#define USE_CLEARCOAT_NORMALMAP":"",e.diffuseRoughnessMap?"#define USE_DIFFUSE_ROUGHNESSMAP":"",e.iridescenceMap?"#define USE_IRIDESCENCEMAP":"",e.iridescenceThicknessMap?"#define USE_IRIDESCENCE_THICKNESSMAP":"",e.specularMap?"#define USE_SPECULARMAP":"",e.specularColorMap?"#define USE_SPECULAR_COLORMAP":"",e.specularIntensityMap?"#define USE_SPECULAR_INTENSITYMAP":"",e.roughnessMap?"#define USE_ROUGHNESSMAP":"",e.metalnessMap?"#define USE_METALNESSMAP":"",e.alphaMap?"#define USE_ALPHAMAP":"",e.alphaHash?"#define USE_ALPHAHASH":"",e.transmission?"#define USE_TRANSMISSION":"",e.transmissionMap?"#define USE_TRANSMISSIONMAP":"",e.thicknessMap?"#define USE_THICKNESSMAP":"",e.sheenColorMap?"#define USE_SHEEN_COLORMAP":"",e.sheenRoughnessMap?"#define USE_SHEEN_ROUGHNESSMAP":"",e.mapUv?"#define MAP_UV "+e.mapUv:"",e.alphaMapUv?"#define ALPHAMAP_UV "+e.alphaMapUv:"",e.lightMapUv?"#define LIGHTMAP_UV "+e.lightMapUv:"",e.aoMapUv?"#define AOMAP_UV "+e.aoMapUv:"",e.emissiveMapUv?"#define EMISSIVEMAP_UV "+e.emissiveMapUv:"",e.bumpMapUv?"#define BUMPMAP_UV "+e.bumpMapUv:"",e.normalMapUv?"#define NORMALMAP_UV "+e.normalMapUv:"",e.displacementMapUv?"#define DISPLACEMENTMAP_UV "+e.displacementMapUv:"",e.metalnessMapUv?"#define METALNESSMAP_UV "+e.metalnessMapUv:"",e.roughnessMapUv?"#define ROUGHNESSMAP_UV "+e.roughnessMapUv:"",e.anisotropyMapUv?"#define ANISOTROPYMAP_UV "+e.anisotropyMapUv:"",e.clearcoatMapUv?"#define CLEARCOATMAP_UV "+e.clearcoatMapUv:"",e.clearcoatNormalMapUv?"#define CLEARCOAT_NORMALMAP_UV "+e.clearcoatNormalMapUv:"",e.clearcoatRoughnessMapUv?"#define CLEARCOAT_ROUGHNESSMAP_UV "+e.clearcoatRoughnessMapUv:"",e.diffuseRoughnessMapUv?"#define DIFFUSE_ROUGHNESSMAP_UV "+e.diffuseRoughnessMapUv:"",e.iridescenceMapUv?"#define IRIDESCENCEMAP_UV "+e.iridescenceMapUv:"",e.iridescenceThicknessMapUv?"#define IRIDESCENCE_THICKNESSMAP_UV "+e.iridescenceThicknessMapUv:"",e.sheenColorMapUv?"#define SHEEN_COLORMAP_UV "+e.sheenColorMapUv:"",e.sheenRoughnessMapUv?"#define SHEEN_ROUGHNESSMAP_UV "+e.sheenRoughnessMapUv:"",e.specularMapUv?"#define SPECULARMAP_UV "+e.specularMapUv:"",e.specularColorMapUv?"#define SPECULAR_COLORMAP_UV "+e.specularColorMapUv:"",e.specularIntensityMapUv?"#define SPECULAR_INTENSITYMAP_UV "+e.specularIntensityMapUv:"",e.transmissionMapUv?"#define TRANSMISSIONMAP_UV "+e.transmissionMapUv:"",e.thicknessMapUv?"#define THICKNESSMAP_UV "+e.thicknessMapUv:"",e.vertexTangents&&e.flatShading===!1?"#define USE_TANGENT":"",e.vertexNormals?"#define HAS_NORMAL":"",e.vertexColors?"#define USE_COLOR":"",e.vertexAlphas?"#define USE_COLOR_ALPHA":"",e.vertexUv1s?"#define USE_UV1":"",e.vertexUv2s?"#define USE_UV2":"",e.vertexUv3s?"#define USE_UV3":"",e.pointsUvs?"#define USE_POINTS_UV":"",e.flatShading?"#define FLAT_SHADED":"",e.skinning?"#define USE_SKINNING":"",e.morphTargets?"#define USE_MORPHTARGETS":"",e.morphNormals&&e.flatShading===!1?"#define USE_MORPHNORMALS":"",e.morphColors?"#define USE_MORPHCOLORS":"",e.morphTargetsCount>0?"#define MORPHTARGETS_TEXTURE_STRIDE "+e.morphTextureStride:"",e.morphTargetsCount>0?"#define MORPHTARGETS_COUNT "+e.morphTargetsCount:"",e.doubleSided?"#define DOUBLE_SIDED":"",e.flipSided?"#define FLIP_SIDED":"",e.shadowMapEnabled?"#define USE_SHADOWMAP":"",e.shadowMapEnabled?"#define "+l:"",e.sizeAttenuation?"#define USE_SIZEATTENUATION":"",e.numLightProbes>0?"#define USE_LIGHT_PROBES":"",e.logarithmicDepthBuffer?"#define USE_LOGARITHMIC_DEPTH_BUFFER":"",e.reversedDepthBuffer?"#define USE_REVERSED_DEPTH_BUFFER":"","uniform mat4 modelMatrix;","uniform mat4 modelViewMatrix;","uniform mat4 projectionMatrix;","uniform mat4 viewMatrix;","uniform mat3 normalMatrix;","uniform vec3 cameraPosition;","uniform bool isOrthographic;","#ifdef USE_INSTANCING","	attribute mat4 instanceMatrix;","#endif","#ifdef USE_INSTANCING_COLOR","	attribute vec3 instanceColor;","#endif","#ifdef USE_INSTANCING_MORPH","	uniform sampler2D morphTexture;","#endif","attribute vec3 position;","attribute vec3 normal;","attribute vec2 uv;","#ifdef USE_UV1","	attribute vec2 uv1;","#endif","#ifdef USE_UV2","	attribute vec2 uv2;","#endif","#ifdef USE_UV3","	attribute vec2 uv3;","#endif","#ifdef USE_TANGENT","	attribute vec4 tangent;","#endif","#if defined( USE_COLOR_ALPHA )","	attribute vec4 color;","#elif defined( USE_COLOR )","	attribute vec3 color;","#endif","#ifdef USE_SKINNING","	attribute vec4 skinIndex;","	attribute vec4 skinWeight;","#endif",`
`].filter(kr).join(`
`),f=[od(e),"#define SHADER_TYPE "+e.shaderType,"#define SHADER_NAME "+e.shaderName,m,e.useFog&&e.fog?"#define USE_FOG":"",e.useFog&&e.fogExp2?"#define FOG_EXP2":"",e.alphaToCoverage?"#define ALPHA_TO_COVERAGE":"",e.map?"#define USE_MAP":"",e.matcap?"#define USE_MATCAP":"",e.envMap?"#define USE_ENVMAP":"",e.envMap?"#define "+c:"",e.envMap?"#define "+h:"",e.envMap?"#define "+d:"",e.envMapPMREM?"#define ENVMAP_MAX_LOD "+e.envMapMaxLod+".0":"",e.envMapPMREM?"#define ENVMAP_SIZE "+e.envMapSize+".0":"",e.lightMap?"#define USE_LIGHTMAP":"",e.aoMap?"#define USE_AOMAP":"",e.bumpMap?"#define USE_BUMPMAP":"",e.normalMap?"#define USE_NORMALMAP":"",e.normalMapObjectSpace?"#define USE_NORMALMAP_OBJECTSPACE":"",e.normalMapTangentSpace?"#define USE_NORMALMAP_TANGENTSPACE":"",e.packedNormalMap?"#define USE_PACKED_NORMALMAP":"",e.emissiveMap?"#define USE_EMISSIVEMAP":"",e.anisotropy?"#define USE_ANISOTROPY":"",e.anisotropyMap?"#define USE_ANISOTROPYMAP":"",e.clearcoat?"#define USE_CLEARCOAT":"",e.clearcoatMap?"#define USE_CLEARCOATMAP":"",e.clearcoatRoughnessMap?"#define USE_CLEARCOAT_ROUGHNESSMAP":"",e.clearcoatNormalMap?"#define USE_CLEARCOAT_NORMALMAP":"",e.diffuseRoughness?"#define USE_DIFFUSE_ROUGHNESS":"",e.diffuseRoughnessMap?"#define USE_DIFFUSE_ROUGHNESSMAP":"",e.dispersion?"#define USE_DISPERSION":"",e.retroreflection?"#define USE_RETROREFLECTION":"",e.iridescence?"#define USE_IRIDESCENCE":"",e.iridescenceMap?"#define USE_IRIDESCENCEMAP":"",e.iridescenceThicknessMap?"#define USE_IRIDESCENCE_THICKNESSMAP":"",e.specularMap?"#define USE_SPECULARMAP":"",e.specularColorMap?"#define USE_SPECULAR_COLORMAP":"",e.specularIntensityMap?"#define USE_SPECULAR_INTENSITYMAP":"",e.roughnessMap?"#define USE_ROUGHNESSMAP":"",e.metalnessMap?"#define USE_METALNESSMAP":"",e.alphaMap?"#define USE_ALPHAMAP":"",e.alphaTest?"#define USE_ALPHATEST":"",e.alphaHash?"#define USE_ALPHAHASH":"",e.sheen?"#define USE_SHEEN":"",e.sheenColorMap?"#define USE_SHEEN_COLORMAP":"",e.sheenRoughnessMap?"#define USE_SHEEN_ROUGHNESSMAP":"",e.transmission?"#define USE_TRANSMISSION":"",e.transmissionMap?"#define USE_TRANSMISSIONMAP":"",e.thicknessMap?"#define USE_THICKNESSMAP":"",e.vertexTangents&&e.flatShading===!1?"#define USE_TANGENT":"",e.vertexColors||e.instancingColor?"#define USE_COLOR":"",e.vertexAlphas||e.batchingColor?"#define USE_COLOR_ALPHA":"",e.vertexUv1s?"#define USE_UV1":"",e.vertexUv2s?"#define USE_UV2":"",e.vertexUv3s?"#define USE_UV3":"",e.pointsUvs?"#define USE_POINTS_UV":"",e.gradientMap?"#define USE_GRADIENTMAP":"",e.flatShading?"#define FLAT_SHADED":"",e.doubleSided?"#define DOUBLE_SIDED":"",e.flipSided?"#define FLIP_SIDED":"",e.shadowMapEnabled?"#define USE_SHADOWMAP":"",e.shadowMapEnabled?"#define "+l:"",e.premultipliedAlpha?"#define PREMULTIPLIED_ALPHA":"",e.numLightProbes>0?"#define USE_LIGHT_PROBES":"",e.decodeVideoTexture?"#define DECODE_VIDEO_TEXTURE":"",e.decodeVideoTextureEmissive?"#define DECODE_VIDEO_TEXTURE_EMISSIVE":"",e.logarithmicDepthBuffer?"#define USE_LOGARITHMIC_DEPTH_BUFFER":"",e.reversedDepthBuffer?"#define USE_REVERSED_DEPTH_BUFFER":"","uniform mat4 viewMatrix;","uniform vec3 cameraPosition;","uniform bool isOrthographic;",e.toneMapping!==Vn?"#define TONE_MAPPING":"",e.toneMapping!==Vn?$t.tonemapping_pars_fragment:"",e.toneMapping!==Vn?k_("toneMapping",e.toneMapping):"",e.dithering?"#define DITHERING":"",e.opaque?"#define OPAQUE":"",$t.colorspace_pars_fragment,O_("linearToOutputTexel",e.outputColorSpace),z_(),e.useDepthPacking?"#define DEPTH_PACKING "+e.depthPacking:"",`
`].filter(kr).join(`
`)),a=Dc(a),a=sd(a,e),a=rd(a,e),o=Dc(o),o=sd(o,e),o=rd(o,e),a=ad(a),o=ad(o),e.isRawShaderMaterial!==!0&&(_=`#version 300 es
`,x=[u,"#define attribute in","#define varying out","#define texture2D texture"].join(`
`)+`
`+x,f=["#define varying in",e.glslVersion===vc?"":"layout(location = 0) out highp vec4 pc_fragColor;",e.glslVersion===vc?"":"#define gl_FragColor pc_fragColor","#define gl_FragDepthEXT gl_FragDepth","#define texture2D texture","#define textureCube texture","#define texture2DProj textureProj","#define texture2DLodEXT textureLod","#define texture2DProjLodEXT textureProjLod","#define textureCubeLodEXT textureLod","#define texture2DGradEXT textureGrad","#define texture2DProjGradEXT textureProjGrad","#define textureCubeGradEXT textureGrad"].join(`
`)+`
`+f);let y=_+x+a,w=_+f+o,M=ed(s,s.VERTEX_SHADER,y),A=ed(s,s.FRAGMENT_SHADER,w);s.attachShader(p,M),s.attachShader(p,A),e.index0AttributeName!==void 0?s.bindAttribLocation(p,0,e.index0AttributeName):e.hasPositionAttribute===!0&&s.bindAttribLocation(p,0,"position"),s.linkProgram(p);function C(E){if(i.debug.checkShaderErrors){let P=s.getProgramInfoLog(p)||"",I=s.getShaderInfoLog(M)||"",F=s.getShaderInfoLog(A)||"",L=P.trim(),V=I.trim(),G=F.trim(),H=!0,st=!0;if(s.getProgramParameter(p,s.LINK_STATUS)===!1)if(H=!1,typeof i.debug.onShaderError=="function")i.debug.onShaderError(s,p,M,A);else{let q=id(s,M,"vertex"),Q=id(s,A,"fragment");zt("WebGLProgram: Shader Error "+s.getError()+" - VALIDATE_STATUS "+s.getProgramParameter(p,s.VALIDATE_STATUS)+`

Material Name: `+E.name+`
Material Type: `+E.type+`

Program Info Log: `+L+`
`+q+`
`+Q)}else L!==""?Ut("WebGLProgram: Program Info Log:",L):(V===""||G==="")&&(st=!1);st&&(E.diagnostics={runnable:H,programLog:L,vertexShader:{log:V,prefix:x},fragmentShader:{log:G,prefix:f}})}s.deleteShader(M),s.deleteShader(A),v=new Ds(s,p),b=G_(s,p)}let v;this.getUniforms=function(){return v===void 0&&C(this),v};let b;this.getAttributes=function(){return b===void 0&&C(this),b};let D=e.rendererExtensionParallelShaderCompile===!1;return this.isReady=function(){return D===!1&&(D=s.getProgramParameter(p,D_)),D},this.destroy=function(){n.releaseStatesOfProgram(this),s.deleteProgram(p),this.program=void 0},this.type=e.shaderType,this.name=e.shaderName,this.id=N_++,this.cacheKey=t,this.usedTimes=1,this.program=p,this.vertexShader=M,this.fragmentShader=A,this}var ex=0,Nc=class{constructor(){this.shaderCache=new Map,this.materialCache=new Map}update(t,e,n){let s=this._getShaderCacheForMaterial(t);return s.has(e)===!1&&(s.add(e),e.usedTimes++),s.has(n)===!1&&(s.add(n),n.usedTimes++),this}remove(t){let e=this.materialCache.get(t);for(let n of e)n.usedTimes--,n.usedTimes===0&&this.shaderCache.delete(n.code);return this.materialCache.delete(t),this}getVertexShaderStage(t){return this._getShaderStage(t.vertexShader)}getFragmentShaderStage(t){return this._getShaderStage(t.fragmentShader)}dispose(){this.shaderCache.clear(),this.materialCache.clear()}_getShaderCacheForMaterial(t){let e=this.materialCache,n=e.get(t);return n===void 0&&(n=new Set,e.set(t,n)),n}_getShaderStage(t){let e=this.shaderCache,n=e.get(t);return n===void 0&&(n=new Uc(t),e.set(t,n)),n}},Uc=class{constructor(t){this.id=ex++,this.code=t,this.usedTimes=0}};function nx(i){return i===Ai||i===Nr||i===Ur}function ix(i,t,e,n,s,r){let a=new Ss,o=new Nc,l=new Set,c=[],h=new Map,d=n.logarithmicDepthBuffer,u={MeshDepthMaterial:"depth",MeshDistanceMaterial:"distance",MeshNormalMaterial:"normal",MeshBasicMaterial:"basic",MeshLambertMaterial:"lambert",MeshPhongMaterial:"phong",MeshToonMaterial:"toon",MeshStandardMaterial:"physical",MeshPhysicalMaterial:"physical",MeshMatcapMaterial:"matcap",LineBasicMaterial:"basic",LineDashedMaterial:"dashed",PointsMaterial:"points",ShadowMaterial:"shadow",SpriteMaterial:"sprite"};function m(v){return l.add(v),v===0?"uv":`uv${v}`}function p(v,b,D,E,P,I){let F=E.fog,L=P.geometry,V=v.isMeshStandardMaterial||v.isMeshLambertMaterial||v.isMeshPhongMaterial?E.environment:null,G=v.isMeshStandardMaterial||v.isMeshLambertMaterial&&!v.envMap||v.isMeshPhongMaterial&&!v.envMap,H=t.get(v.envMap||V,G),st=u[v.type],q=n.precision;v.precision!==null&&(q=n.getMaxPrecision(v.precision),q!==v.precision&&Ut("WebGLProgram.getParameters:",v.precision,"not supported, using",q,"instead."));let Q=L.morphAttributes.position||L.morphAttributes.normal||L.morphAttributes.color,it=Q!==void 0?Q.length:0,St=0;L.morphAttributes.position!==void 0&&(St=1),L.morphAttributes.normal!==void 0&&(St=2),L.morphAttributes.color!==void 0&&(St=3);let Ot,tt,dt,Mt;if(st){let xt=nn[st];Ot=xt.vertexShader,tt=xt.fragmentShader}else{Ot=v.vertexShader,tt=v.fragmentShader;let xt=o.getVertexShaderStage(v),ae=o.getFragmentShaderStage(v);o.update(v,xt,ae),dt=xt.id,Mt=ae.id}let Pt=i.getRenderTarget(),gt=i.state.buffers.depth.getReversed(),Bt=P.isInstancedMesh===!0,oe=P.isBatchedMesh===!0,It=!!v.map,jt=!!v.matcap,Kt=!!H,Dt=Kt&&H.isPMREMTexture===!0,de=!!v.aoMap,ne=!!v.lightMap,Se=!!v.bumpMap&&v.wireframe===!1,le=!!v.normalMap,Re=!!v.displacementMap,ve=!!v.emissiveMap,Me=!!v.metalnessMap,we=!!v.roughnessMap,Ee=v.anisotropy>0,k=v.clearcoat>0,pe=v.diffuseRoughness>0,Xt=v.dispersion>0,ie=v.retroreflectivity>0,pt=v.iridescence>0,me=v.sheen>0,$=v.transmission>0,rt=Ee&&!!v.anisotropyMap,R=k&&!!v.clearcoatMap,S=k&&!!v.clearcoatNormalMap,z=k&&!!v.clearcoatRoughnessMap,ot=pe&&!!v.diffuseRoughnessMap,et=pt&&!!v.iridescenceMap,ct=pt&&!!v.iridescenceThicknessMap,ht=me&&!!v.sheenColorMap,J=me&&!!v.sheenRoughnessMap,j=!!v.specularMap,ut=!!v.specularColorMap,U=!!v.specularIntensityMap,nt=$&&!!v.transmissionMap,N=$&&!!v.thicknessMap,Z=!!v.gradientMap,K=!!v.alphaMap,lt=v.alphaTest>0,ft=!!v.alphaHash,Nt=!!v.extensions,at=Vn;v.toneMapped&&(Pt===null||Pt.isXRRenderTarget===!0)&&(at=i.toneMapping);let At=Dt?H.isCompressedCubeTexture?H.image[0].mipmaps:H.mipmaps:null,kt={shaderID:st,shaderType:v.type,shaderName:v.name,vertexShader:Ot,fragmentShader:tt,defines:v.defines,customVertexShaderID:dt,customFragmentShaderID:Mt,isRawShaderMaterial:v.isRawShaderMaterial===!0,glslVersion:v.glslVersion,precision:q,batching:oe,batchingColor:oe&&P._colorsTexture!==null,instancing:Bt,instancingColor:Bt&&P.instanceColor!==null,instancingMorph:Bt&&P.morphTexture!==null,outputColorSpace:Pt===null?i.outputColorSpace:Pt.isXRRenderTarget===!0?Pt.texture.colorSpace:Zt.workingColorSpace,alphaToCoverage:!!v.alphaToCoverage,map:It,matcap:jt,envMap:Kt,envMapMode:Kt&&H.mapping,envMapPMREM:Dt,envMapMaxLod:Dt?At.length-1:null,envMapSize:Dt?At[0].width:null,aoMap:de,lightMap:ne,bumpMap:Se,normalMap:le,displacementMap:Re,emissiveMap:ve,normalMapObjectSpace:le&&v.normalMapType===Iu,normalMapTangentSpace:le&&v.normalMapType===Fr,packedNormalMap:le&&v.normalMapType===Fr&&nx(v.normalMap.format),metalnessMap:Me,roughnessMap:we,anisotropy:Ee,anisotropyMap:rt,clearcoat:k,clearcoatMap:R,clearcoatNormalMap:S,clearcoatRoughnessMap:z,diffuseRoughness:pe,diffuseRoughnessMap:ot,dispersion:Xt,retroreflection:ie,iridescence:pt,iridescenceMap:et,iridescenceThicknessMap:ct,sheen:me,sheenColorMap:ht,sheenRoughnessMap:J,specularMap:j,specularColorMap:ut,specularIntensityMap:U,transmission:$,transmissionMap:nt,thicknessMap:N,gradientMap:Z,opaque:v.transparent===!1&&v.blending===Ps&&v.alphaToCoverage===!1,alphaMap:K,alphaTest:lt,alphaHash:ft,combine:v.combine,mapUv:It&&m(v.map.channel),aoMapUv:de&&m(v.aoMap.channel),lightMapUv:ne&&m(v.lightMap.channel),bumpMapUv:Se&&m(v.bumpMap.channel),normalMapUv:le&&m(v.normalMap.channel),displacementMapUv:Re&&m(v.displacementMap.channel),emissiveMapUv:ve&&m(v.emissiveMap.channel),metalnessMapUv:Me&&m(v.metalnessMap.channel),roughnessMapUv:we&&m(v.roughnessMap.channel),anisotropyMapUv:rt&&m(v.anisotropyMap.channel),clearcoatMapUv:R&&m(v.clearcoatMap.channel),clearcoatNormalMapUv:S&&m(v.clearcoatNormalMap.channel),clearcoatRoughnessMapUv:z&&m(v.clearcoatRoughnessMap.channel),diffuseRoughnessMapUv:ot&&m(v.diffuseRoughnessMap.channel),iridescenceMapUv:et&&m(v.iridescenceMap.channel),iridescenceThicknessMapUv:ct&&m(v.iridescenceThicknessMap.channel),sheenColorMapUv:ht&&m(v.sheenColorMap.channel),sheenRoughnessMapUv:J&&m(v.sheenRoughnessMap.channel),specularMapUv:j&&m(v.specularMap.channel),specularColorMapUv:ut&&m(v.specularColorMap.channel),specularIntensityMapUv:U&&m(v.specularIntensityMap.channel),transmissionMapUv:nt&&m(v.transmissionMap.channel),thicknessMapUv:N&&m(v.thicknessMap.channel),alphaMapUv:K&&m(v.alphaMap.channel),vertexTangents:!!L.attributes.tangent&&(le||Ee),vertexNormals:!!L.attributes.normal,vertexColors:v.vertexColors,vertexAlphas:v.vertexColors===!0&&!!L.attributes.color&&L.attributes.color.itemSize===4,pointsUvs:P.isPoints===!0&&!!L.attributes.uv&&(It||K),fog:!!F,useFog:v.fog===!0,fogExp2:!!F&&F.isFogExp2,flatShading:v.wireframe===!1&&(v.flatShading===!0||L.attributes.normal===void 0&&le===!1&&(v.isMeshLambertMaterial||v.isMeshPhongMaterial||v.isMeshStandardMaterial||v.isMeshPhysicalMaterial)),sizeAttenuation:v.sizeAttenuation===!0,logarithmicDepthBuffer:d,reversedDepthBuffer:gt,skinning:P.isSkinnedMesh===!0,hasPositionAttribute:L.attributes.position!==void 0,morphTargets:L.morphAttributes.position!==void 0,morphNormals:L.morphAttributes.normal!==void 0,morphColors:L.morphAttributes.color!==void 0,morphTargetsCount:it,morphTextureStride:St,numSunLights:b.sun.length,numDirLights:b.directional.length,numPointLights:b.point.length,numSpotLights:b.spot.length,numSpotLightMaps:b.spotLightMap.length,numRectAreaLights:b.rectArea.length,numHemiLights:b.hemi.length,numSunLightShadows:b.sunShadowMap.length,numDirLightShadows:b.directionalShadowMap.length,numPointLightShadows:b.pointShadowMap.length,numSpotLightShadows:b.spotShadowMap.length,numSpotLightShadowsWithMaps:b.numSpotLightShadowsWithMaps,numLightProbes:b.numLightProbes,numLightProbeGrids:I.filter(xt=>xt.texture!==null).length,numClippingPlanes:r.numPlanes,numClipIntersection:r.numIntersection,dithering:v.dithering,shadowMapEnabled:i.shadowMap.enabled&&D.length>0,shadowMapType:i.shadowMap.type,toneMapping:at,decodeVideoTexture:It&&v.map.isVideoTexture===!0&&Zt.getTransfer(v.map.colorSpace)===se,decodeVideoTextureEmissive:ve&&v.emissiveMap.isVideoTexture===!0&&Zt.getTransfer(v.emissiveMap.colorSpace)===se,premultipliedAlpha:v.premultipliedAlpha,doubleSided:v.side===pn,flipSided:v.side===Ve,useDepthPacking:v.depthPacking>=0,depthPacking:v.depthPacking||0,index0AttributeName:v.index0AttributeName,extensionClipCullDistance:Nt&&v.extensions.clipCullDistance===!0&&e.has("WEBGL_clip_cull_distance"),extensionMultiDraw:(Nt&&v.extensions.multiDraw===!0||oe)&&e.has("WEBGL_multi_draw"),rendererExtensionParallelShaderCompile:e.has("KHR_parallel_shader_compile"),customProgramCacheKey:v.customProgramCacheKey()};return kt.vertexUv1s=l.has(1),kt.vertexUv2s=l.has(2),kt.vertexUv3s=l.has(3),l.clear(),kt}function x(v){let b=[];if(v.shaderID?b.push(v.shaderID):(b.push(v.customVertexShaderID),b.push(v.customFragmentShaderID)),v.defines!==void 0)for(let D in v.defines)b.push(D),b.push(v.defines[D]);return v.isRawShaderMaterial===!1&&(f(b,v),_(b,v),b.push(i.outputColorSpace)),b.push(v.customProgramCacheKey),b.join()}function f(v,b){v.push(b.precision),v.push(b.outputColorSpace),v.push(b.envMapMode),v.push(b.envMapPMREM),v.push(b.envMapMaxLod),v.push(b.envMapSize),v.push(b.mapUv),v.push(b.alphaMapUv),v.push(b.lightMapUv),v.push(b.aoMapUv),v.push(b.bumpMapUv),v.push(b.normalMapUv),v.push(b.displacementMapUv),v.push(b.emissiveMapUv),v.push(b.metalnessMapUv),v.push(b.roughnessMapUv),v.push(b.anisotropyMapUv),v.push(b.clearcoatMapUv),v.push(b.clearcoatNormalMapUv),v.push(b.clearcoatRoughnessMapUv),v.push(b.diffuseRoughnessMapUv),v.push(b.iridescenceMapUv),v.push(b.iridescenceThicknessMapUv),v.push(b.sheenColorMapUv),v.push(b.sheenRoughnessMapUv),v.push(b.specularMapUv),v.push(b.specularColorMapUv),v.push(b.specularIntensityMapUv),v.push(b.transmissionMapUv),v.push(b.thicknessMapUv),v.push(b.combine),v.push(b.fogExp2),v.push(b.sizeAttenuation),v.push(b.morphTargetsCount),v.push(b.numSunLights),v.push(b.numDirLights),v.push(b.numPointLights),v.push(b.numSpotLights),v.push(b.numSpotLightMaps),v.push(b.numHemiLights),v.push(b.numRectAreaLights),v.push(b.numSunLightShadows),v.push(b.numDirLightShadows),v.push(b.numPointLightShadows),v.push(b.numSpotLightShadows),v.push(b.numSpotLightShadowsWithMaps),v.push(b.numLightProbes),v.push(b.numLightProbeGrids),v.push(b.shadowMapType),v.push(b.toneMapping),v.push(b.numClippingPlanes),v.push(b.numClipIntersection),v.push(b.depthPacking)}function _(v,b){a.disableAll(),b.instancing&&a.enable(0),b.instancingColor&&a.enable(1),b.instancingMorph&&a.enable(2),b.matcap&&a.enable(3),b.envMap&&a.enable(4),b.normalMapObjectSpace&&a.enable(5),b.normalMapTangentSpace&&a.enable(6),b.clearcoat&&a.enable(7),b.iridescence&&a.enable(8),b.alphaTest&&a.enable(9),b.vertexColors&&a.enable(10),b.vertexAlphas&&a.enable(11),b.vertexUv1s&&a.enable(12),b.vertexUv2s&&a.enable(13),b.vertexUv3s&&a.enable(14),b.vertexTangents&&a.enable(15),b.anisotropy&&a.enable(16),b.alphaHash&&a.enable(17),b.batching&&a.enable(18),b.dispersion&&a.enable(19),b.retroreflection&&a.enable(24),b.diffuseRoughness&&a.enable(25),b.batchingColor&&a.enable(20),b.gradientMap&&a.enable(21),b.packedNormalMap&&a.enable(22),b.vertexNormals&&a.enable(23),v.push(a.mask),a.disableAll(),b.fog&&a.enable(0),b.useFog&&a.enable(1),b.flatShading&&a.enable(2),b.logarithmicDepthBuffer&&a.enable(3),b.reversedDepthBuffer&&a.enable(4),b.skinning&&a.enable(5),b.morphTargets&&a.enable(6),b.morphNormals&&a.enable(7),b.morphColors&&a.enable(8),b.premultipliedAlpha&&a.enable(9),b.shadowMapEnabled&&a.enable(10),b.doubleSided&&a.enable(11),b.flipSided&&a.enable(12),b.useDepthPacking&&a.enable(13),b.dithering&&a.enable(14),b.transmission&&a.enable(15),b.sheen&&a.enable(16),b.opaque&&a.enable(17),b.pointsUvs&&a.enable(18),b.decodeVideoTexture&&a.enable(19),b.decodeVideoTextureEmissive&&a.enable(20),b.alphaToCoverage&&a.enable(21),b.numLightProbeGrids>0&&a.enable(22),b.hasPositionAttribute&&a.enable(23),v.push(a.mask)}function y(v){let b=u[v.type],D;if(b){let E=nn[b];D=Or.clone(E.uniforms)}else D=v.uniforms;return D}function w(v,b){let D=h.get(b);return D!==void 0?++D.usedTimes:(D=new tx(i,b,v,s),c.push(D),h.set(b,D)),D}function M(v){if(--v.usedTimes===0){let b=c.indexOf(v);c[b]=c[c.length-1],c.pop(),h.delete(v.cacheKey),v.destroy()}}function A(v){o.remove(v)}function C(){o.dispose()}return{getParameters:p,getProgramCacheKey:x,getUniforms:y,acquireProgram:w,releaseProgram:M,releaseShaderCache:A,programs:c,dispose:C}}function sx(){let i=new WeakMap;function t(a){return i.has(a)}function e(a){let o=i.get(a);return o===void 0&&(o={},i.set(a,o)),o}function n(a){i.delete(a)}function s(a,o,l){i.get(a)[o]=l}function r(){i=new WeakMap}return{has:t,get:e,remove:n,update:s,dispose:r}}function rx(i,t){return i.groupOrder!==t.groupOrder?i.groupOrder-t.groupOrder:i.renderOrder!==t.renderOrder?i.renderOrder-t.renderOrder:i.material.id!==t.material.id?i.material.id-t.material.id:i.materialVariant!==t.materialVariant?i.materialVariant-t.materialVariant:i.z!==t.z?i.z-t.z:i.id-t.id}function ld(i,t){return i.groupOrder!==t.groupOrder?i.groupOrder-t.groupOrder:i.renderOrder!==t.renderOrder?i.renderOrder-t.renderOrder:i.z!==t.z?t.z-i.z:i.id-t.id}function cd(){let i=[],t=0,e=[],n=[],s=[];function r(){t=0,e.length=0,n.length=0,s.length=0}function a(u){let m=0;return u.isInstancedMesh&&(m+=2),u.isSkinnedMesh&&(m+=1),m}function o(u,m,p,x,f,_){let y=i[t];return y===void 0?(y={id:u.id,object:u,geometry:m,material:p,materialVariant:a(u),groupOrder:x,renderOrder:u.renderOrder,z:f,group:_},i[t]=y):(y.id=u.id,y.object=u,y.geometry=m,y.material=p,y.materialVariant=a(u),y.groupOrder=x,y.renderOrder=u.renderOrder,y.z=f,y.group=_),t++,y}function l(u,m,p,x,f,_,y){y.reversedDepth===!0&&(f=-f);let w=o(u,m,p,x,f,_);p.transmission>0?n.push(w):p.transparent===!0?s.push(w):e.push(w)}function c(u,m,p,x,f,_){let y=o(u,m,p,x,f,_);p.transmission>0?n.unshift(y):p.transparent===!0?s.unshift(y):e.unshift(y)}function h(u,m){e.length>1&&e.sort(u||rx),n.length>1&&n.sort(m||ld),s.length>1&&s.sort(m||ld)}function d(){for(let u=t,m=i.length;u<m;u++){let p=i[u];if(p.id===null)break;p.id=null,p.object=null,p.geometry=null,p.material=null,p.group=null}}return{opaque:e,transmissive:n,transparent:s,init:r,push:l,unshift:c,finish:d,sort:h}}function ax(){let i=new WeakMap;function t(n,s){let r=i.get(n),a;return r===void 0?(a=new cd,i.set(n,[a])):s>=r.length?(a=new cd,r.push(a)):a=r[s],a}function e(){i=new WeakMap}return{get:t,dispose:e}}function ox(){let i={};return{get:function(t){if(i[t.id]!==void 0)return i[t.id];let e;switch(t.type){case"SunLight":case"DirectionalLight":e={direction:new O,color:new Ht};break;case"SpotLight":e={position:new O,direction:new O,color:new Ht,distance:0,coneCos:0,penumbraCos:0,decay:0};break;case"PointLight":e={position:new O,color:new Ht,distance:0,decay:0};break;case"HemisphereLight":e={direction:new O,skyColor:new Ht,groundColor:new Ht};break;case"RectAreaLight":e={color:new Ht,position:new O,halfWidth:new O,halfHeight:new O};break}return i[t.id]=e,e}}}function lx(){let i={};return{get:function(t){if(i[t.id]!==void 0)return i[t.id];let e;switch(t.type){case"SunLight":case"DirectionalLight":e={shadowIntensity:1,shadowBias:0,shadowNormalBias:0,shadowRadius:1,shadowMapSize:new Ft};break;case"SpotLight":e={shadowIntensity:1,shadowBias:0,shadowNormalBias:0,shadowRadius:1,shadowMapSize:new Ft};break;case"PointLight":e={shadowIntensity:1,shadowBias:0,shadowNormalBias:0,shadowRadius:1,shadowMapSize:new Ft,shadowCameraNear:1,shadowCameraFar:1e3};break}return i[t.id]=e,e}}}var cx=0;function hx(i,t){return(t.castShadow?2:0)-(i.castShadow?2:0)+(t.map?1:0)-(i.map?1:0)}function ux(i){let t=new ox,e=lx(),n={version:0,hash:{sunLength:-1,directionalLength:-1,pointLength:-1,spotLength:-1,rectAreaLength:-1,hemiLength:-1,numSunShadows:-1,numDirectionalShadows:-1,numPointShadows:-1,numSpotShadows:-1,numSpotMaps:-1,numLightProbes:-1},ambient:[0,0,0],probe:[],sun:[],sunShadow:[],sunShadowMap:[],sunShadowMatrix:[],sunShadowCascade:[],directional:[],directionalShadow:[],directionalShadowMap:[],directionalShadowMatrix:[],spot:[],spotLightMap:[],spotShadow:[],spotShadowMap:[],spotLightMatrix:[],rectArea:[],rectAreaLTC1:null,rectAreaLTC2:null,point:[],pointShadow:[],pointShadowMap:[],pointShadowMatrix:[],hemi:[],numSpotLightShadowsWithMaps:0,numLightProbes:0};for(let c=0;c<9;c++)n.probe.push(new O);let s=new O,r=new Jt,a=new Jt;function o(c){let h=0,d=0,u=0;for(let I=0;I<9;I++)n.probe[I].set(0,0,0);let m=0,p=0,x=0,f=0,_=0,y=0,w=0,M=0,A=0,C=0,v=0,b=0,D=0,E=0;c.sort(hx);for(let I=0,F=c.length;I<F;I++){let L=c[I],V=L.color,G=L.intensity,H=L.distance,st=null;if(L.shadow&&L.shadow.map&&(L.shadow.map.texture.format===Ai?st=L.shadow.map.texture:st=L.shadow.map.depthTexture||L.shadow.map.texture),L.isAmbientLight)h+=V.r*G,d+=V.g*G,u+=V.b*G;else if(L.isLightProbe){for(let q=0;q<9;q++)n.probe[q].addScaledVector(L.sh.coefficients[q],G);E++}else if(L.isSunLight){let q=t.get(L);if(q.color.copy(L.color).multiplyScalar(L.intensity),L.castShadow){let Q=L.shadow,it=e.get(L);it.shadowIntensity=Q.intensity,it.shadowBias=Q.bias,it.shadowNormalBias=Q.normalBias,it.shadowRadius=Q.radius,it.shadowMapSize.copy(Q.mapSize).multiply(Q.getFrameExtents()),n.sunShadow[p]=it,n.sunShadowMap[p]=st;let St=Q.getViewportCount();for(let Ot=0;Ot<St;Ot++)n.sunShadowMatrix[x+Ot]=Q.getMatrix(Ot),n.sunShadowCascade[x+Ot]=Q._cascadeData[Ot];x+=St,p++}n.sun[m]=q,m++}else if(L.isDirectionalLight){let q=t.get(L);if(q.color.copy(L.color).multiplyScalar(L.intensity),L.castShadow){let Q=L.shadow,it=e.get(L);it.shadowIntensity=Q.intensity,it.shadowBias=Q.bias,it.shadowNormalBias=Q.normalBias,it.shadowRadius=Q.radius,it.shadowMapSize=Q.mapSize,n.directionalShadow[f]=it,n.directionalShadowMap[f]=st,n.directionalShadowMatrix[f]=L.shadow.matrix,A++}n.directional[f]=q,f++}else if(L.isSpotLight){let q=t.get(L);q.position.setFromMatrixPosition(L.matrixWorld),q.color.copy(V).multiplyScalar(G),q.distance=H,q.coneCos=Math.cos(L.angle),q.penumbraCos=Math.cos(L.angle*(1-L.penumbra)),q.decay=L.decay,n.spot[y]=q;let Q=L.shadow;if(L.map&&(n.spotLightMap[b]=L.map,b++,Q.updateMatrices(L),L.castShadow&&D++),n.spotLightMatrix[y]=Q.matrix,L.castShadow){let it=e.get(L);it.shadowIntensity=Q.intensity,it.shadowBias=Q.bias,it.shadowNormalBias=Q.normalBias,it.shadowRadius=Q.radius,it.shadowMapSize=Q.mapSize,n.spotShadow[y]=it,n.spotShadowMap[y]=st,v++}y++}else if(L.isRectAreaLight){let q=t.get(L);q.color.copy(V).multiplyScalar(G),q.halfWidth.set(L.width*.5,0,0),q.halfHeight.set(0,L.height*.5,0),n.rectArea[w]=q,w++}else if(L.isPointLight){let q=t.get(L);if(q.color.copy(L.color).multiplyScalar(L.intensity),q.distance=L.distance,q.decay=L.decay,L.castShadow){let Q=L.shadow,it=e.get(L);it.shadowIntensity=Q.intensity,it.shadowBias=Q.bias,it.shadowNormalBias=Q.normalBias,it.shadowRadius=Q.radius,it.shadowMapSize=Q.mapSize,it.shadowCameraNear=Q.camera.near,it.shadowCameraFar=Q.camera.far,n.pointShadow[_]=it,n.pointShadowMap[_]=st,n.pointShadowMatrix[_]=L.shadow.matrix,C++}n.point[_]=q,_++}else if(L.isHemisphereLight){let q=t.get(L);q.skyColor.copy(L.color).multiplyScalar(G),q.groundColor.copy(L.groundColor).multiplyScalar(G),n.hemi[M]=q,M++}}w>0&&(i.has("OES_texture_float_linear")===!0?(n.rectAreaLTC1=vt.LTC_FLOAT_1,n.rectAreaLTC2=vt.LTC_FLOAT_2):(n.rectAreaLTC1=vt.LTC_HALF_1,n.rectAreaLTC2=vt.LTC_HALF_2)),n.ambient[0]=h,n.ambient[1]=d,n.ambient[2]=u;let P=n.hash;(P.sunLength!==m||P.directionalLength!==f||P.pointLength!==_||P.spotLength!==y||P.rectAreaLength!==w||P.hemiLength!==M||P.numSunShadows!==p||P.numDirectionalShadows!==A||P.numPointShadows!==C||P.numSpotShadows!==v||P.numSpotMaps!==b||P.numLightProbes!==E)&&(n.sun.length=m,n.directional.length=f,n.spot.length=y,n.rectArea.length=w,n.point.length=_,n.hemi.length=M,n.sunShadow.length=p,n.sunShadowMap.length=p,n.sunShadowMatrix.length=x,n.sunShadowCascade.length=x,n.directionalShadow.length=A,n.directionalShadowMap.length=A,n.directionalShadowMatrix.length=A,n.pointShadow.length=C,n.pointShadowMap.length=C,n.pointShadowMatrix.length=C,n.spotShadow.length=v,n.spotShadowMap.length=v,n.spotLightMatrix.length=v+b-D,n.spotLightMap.length=b,n.numSpotLightShadowsWithMaps=D,n.numLightProbes=E,P.sunLength=m,P.directionalLength=f,P.pointLength=_,P.spotLength=y,P.rectAreaLength=w,P.hemiLength=M,P.numSunShadows=p,P.numDirectionalShadows=A,P.numPointShadows=C,P.numSpotShadows=v,P.numSpotMaps=b,P.numLightProbes=E,n.version=cx++)}function l(c,h){let d=0,u=0,m=0,p=0,x=0,f=0,_=h.matrixWorldInverse;for(let y=0,w=c.length;y<w;y++){let M=c[y];if(M.isSunLight){let A=n.sun[d];A.direction.setFromMatrixPosition(M.matrixWorld),A.direction.transformDirection(_),d++}else if(M.isDirectionalLight){let A=n.directional[u];A.direction.setFromMatrixPosition(M.matrixWorld),s.setFromMatrixPosition(M.target.matrixWorld),A.direction.sub(s),A.direction.transformDirection(_),u++}else if(M.isSpotLight){let A=n.spot[p];A.position.setFromMatrixPosition(M.matrixWorld),A.position.applyMatrix4(_),A.direction.setFromMatrixPosition(M.matrixWorld),s.setFromMatrixPosition(M.target.matrixWorld),A.direction.sub(s),A.direction.transformDirection(_),p++}else if(M.isRectAreaLight){let A=n.rectArea[x];A.position.setFromMatrixPosition(M.matrixWorld),A.position.applyMatrix4(_),a.identity(),r.copy(M.matrixWorld),r.premultiply(_),a.extractRotation(r),A.halfWidth.set(M.width*.5,0,0),A.halfHeight.set(0,M.height*.5,0),A.halfWidth.applyMatrix4(a),A.halfHeight.applyMatrix4(a),x++}else if(M.isPointLight){let A=n.point[m];A.position.setFromMatrixPosition(M.matrixWorld),A.position.applyMatrix4(_),m++}else if(M.isHemisphereLight){let A=n.hemi[f];A.direction.setFromMatrixPosition(M.matrixWorld),A.direction.transformDirection(_),f++}}}return{setup:o,setupView:l,state:n}}function hd(i){let t=new ux(i),e=[],n=[],s=[];function r(d){h.camera=d,e.length=0,n.length=0,s.length=0}function a(d){d.isLightProbeGrid?s.push(d):e.push(d)}function o(d){n.push(d)}function l(){t.setup(e),s.sort((d,u)=>d.priority-u.priority||d.id-u.id)}function c(d){t.setupView(e,d)}let h={lightsArray:e,shadowsArray:n,lightProbeGridArray:s,camera:null,lights:t,transmissionRenderTarget:{},textureUnits:0};return{init:r,state:h,setupLights:l,setupLightsView:c,pushLight:a,pushShadow:o}}function dx(i){let t=new WeakMap;function e(s,r=0){let a=t.get(s),o;return a===void 0?(o=new hd(i),t.set(s,[o])):r>=a.length?(o=new hd(i),a.push(o)):o=a[r],o}function n(){t=new WeakMap}return{get:e,dispose:n}}var fx=`void main() {
	gl_Position = vec4( position, 1.0 );
}`,px=`uniform sampler2D shadow_pass;
uniform vec2 resolution;
uniform float radius;
void main() {
	const float samples = float( VSM_SAMPLES );
	float mean = 0.0;
	float squared_mean = 0.0;
	float uvStride = samples <= 1.0 ? 0.0 : 2.0 / ( samples - 1.0 );
	float uvStart = samples <= 1.0 ? 0.0 : - 1.0;
	for ( float i = 0.0; i < samples; i ++ ) {
		float uvOffset = uvStart + i * uvStride;
		#ifdef HORIZONTAL_PASS
			vec2 distribution = texture2D( shadow_pass, ( gl_FragCoord.xy + vec2( uvOffset, 0.0 ) * radius ) / resolution ).rg;
			mean += distribution.x;
			squared_mean += distribution.y * distribution.y + distribution.x * distribution.x;
		#else
			float depth = texture2D( shadow_pass, ( gl_FragCoord.xy + vec2( 0.0, uvOffset ) * radius ) / resolution ).r;
			mean += depth;
			squared_mean += depth * depth;
		#endif
	}
	mean = mean / samples;
	squared_mean = squared_mean / samples;
	float std_dev = sqrt( max( 0.0, squared_mean - mean * mean ) );
	gl_FragColor = vec4( mean, std_dev, 0.0, 1.0 );
}`,mx=[new O(1,0,0),new O(-1,0,0),new O(0,1,0),new O(0,-1,0),new O(0,0,1),new O(0,0,-1)],gx=[new O(0,-1,0),new O(0,-1,0),new O(0,0,1),new O(0,0,-1),new O(0,-1,0),new O(0,-1,0)],ud=new Jt,Br=new O,Rc=new O;function _x(i,t,e){let n=new zn,s=new Ft,r=new Ft,a=new re,o=new Ga,l=new Wa,c={},h=e.maxTextureSize,d={[Ei]:Ve,[Ve]:Ei,[pn]:pn},u=new vn({defines:{VSM_SAMPLES:8},uniforms:{shadow_pass:{value:null},resolution:{value:new Ft},radius:{value:4}},vertexShader:fx,fragmentShader:px}),m=u.clone();m.defines.HORIZONTAL_PASS=1;let p=new ke;p.setAttribute("position",new Ae(new Float32Array([-1,-1,.5,3,-1,.5,-1,3,.5]),3));let x=new xe(p,u),f=this;this.enabled=!1,this.autoUpdate=!0,this.needsUpdate=!1,this.type=Tr;let _=this.type;this.render=function(C,v,b){if(f.enabled===!1||f.autoUpdate===!1&&f.needsUpdate===!1||C.length===0)return;this.type===lu&&(Ut("WebGLShadowMap: PCFSoftShadowMap has been removed. Using PCFShadowMap instead."),this.type=Tr);let D=i.getRenderTarget(),E=i.getActiveCubeFace(),P=i.getActiveMipmapLevel(),I=i.state;I.setBlending(Gi),I.buffers.depth.getReversed()===!0?I.buffers.color.setClear(0,0,0,0):I.buffers.color.setClear(1,1,1,1),I.buffers.depth.setTest(!0),I.setScissorTest(!1);let F=_!==this.type;F&&v.traverse(function(L){L.material&&(Array.isArray(L.material)?L.material.forEach(V=>V.needsUpdate=!0):L.material.needsUpdate=!0)});for(let L=0,V=C.length;L<V;L++){let G=C[L],H=G.shadow;if(H===void 0){Ut("WebGLShadowMap:",G,"has no shadow.");continue}if(H.autoUpdate===!1&&H.needsUpdate===!1)continue;s.copy(H.mapSize);let st=H.getFrameExtents();s.multiply(st),r.copy(H.mapSize),(s.x>h||s.y>h)&&(s.x>h&&(r.x=Math.floor(h/st.x),s.x=r.x*st.x,H.mapSize.x=r.x),s.y>h&&(r.y=Math.floor(h/st.y),s.y=r.y*st.y,H.mapSize.y=r.y));let q=i.state.buffers.depth.getReversed();if(H.camera._reversedDepth=q,H.map===null||F===!0){if(H.map!==null&&(H.map.depthTexture!==null&&(H.map.depthTexture.dispose(),H.map.depthTexture=null),H.map.dispose()),this.type===Rs){if(G.isPointLight){Ut("WebGLShadowMap: VSM shadow maps are not supported for PointLights. Use PCF or BasicShadowMap instead.");continue}H.map=new dn(s.x,s.y,{format:Ai,type:Dn,minFilter:en,magFilter:en,generateMipmaps:!1}),H.map.texture.name=G.name+".shadowMap",H.map.depthTexture=new ii(s.x,s.y,yn),H.map.depthTexture.name=G.name+".shadowMapDepth",H.map.depthTexture.format=ei,H.map.depthTexture.compareFunction=null,H.map.depthTexture.minFilter=Be,H.map.depthTexture.magFilter=Be}else G.isPointLight?(H.map=new zr(s.x),H.map.depthTexture=new ur(s.x,Ln)):(H.map=new dn(s.x,s.y),H.map.depthTexture=new ii(s.x,s.y,Ln)),H.map.depthTexture.name=G.name+".shadowMap",H.map.depthTexture.format=ei,this.type===Tr?(H.map.depthTexture.compareFunction=q?gc:mc,H.map.depthTexture.minFilter=en,H.map.depthTexture.magFilter=en):(H.map.depthTexture.compareFunction=null,H.map.depthTexture.minFilter=Be,H.map.depthTexture.magFilter=Be);H.camera.updateProjectionMatrix()}H.map.isWebGLCubeRenderTarget!==!0&&(H.map.width!==s.x||H.map.height!==s.y)&&H.map.setSize(s.x,s.y);let Q=H.map.isWebGLCubeRenderTarget?6:H.getViewportCount();G.isPointLight!==!0&&H.updateMatrices(G,b);let it=(H.camera.layers.mask&4294967294)!==0?H.camera.layers:b.layers;for(let St=0;St<Q;St++){let Ot=H.getCamera(St);if(G.isPointLight){let tt=H.camera,dt=H.matrix,Mt=G.distance||tt.far;Mt!==tt.far&&(tt.far=Mt,tt.updateProjectionMatrix()),Br.setFromMatrixPosition(G.matrixWorld),tt.position.copy(Br),Rc.copy(tt.position),Rc.add(mx[St]),tt.up.copy(gx[St]),tt.lookAt(Rc),tt.updateMatrixWorld(),dt.makeTranslation(-Br.x,-Br.y,-Br.z),ud.multiplyMatrices(tt.projectionMatrix,tt.matrixWorldInverse),H._frustum.setFromProjectionMatrix(ud,tt.coordinateSystem,tt.reversedDepth)}if(H.map.isWebGLCubeRenderTarget)i.setRenderTarget(H.map,St),i.clear();else{St===0&&(i.setRenderTarget(H.map),i.clear());let tt=H.getViewport(St);a.set(r.x*tt.x,r.y*tt.y,r.x*tt.z,r.y*tt.w),I.viewport(a)}n=H.getFrustum(St),M(v,b,Ot,G,it,this.type)}H.isPointLightShadow!==!0&&this.type===Rs&&y(H,b),H.needsUpdate=!1}_=this.type,f.needsUpdate=!1,i.setRenderTarget(D,E,P)};function y(C,v){let b=t.update(x);u.defines.VSM_SAMPLES!==C.blurSamples&&(u.defines.VSM_SAMPLES=C.blurSamples,m.defines.VSM_SAMPLES=C.blurSamples,u.needsUpdate=!0,m.needsUpdate=!0),C.mapPass===null?C.mapPass=new dn(s.x,s.y,{format:Ai,type:Dn}):(C.mapPass.width!==C.map.width||C.mapPass.height!==C.map.height)&&C.mapPass.setSize(C.map.width,C.map.height),u.uniforms.shadow_pass.value=C.map.depthTexture,u.uniforms.resolution.value.set(C.map.width,C.map.height),u.uniforms.radius.value=C.radius,i.setRenderTarget(C.mapPass),i.clear(),i.renderBufferDirect(v,null,b,u,x,null),m.uniforms.shadow_pass.value=C.mapPass.texture,m.uniforms.resolution.value.set(C.map.width,C.map.height),m.uniforms.radius.value=C.radius,i.setRenderTarget(C.map),i.clear(),i.renderBufferDirect(v,null,b,m,x,null)}function w(C,v,b,D){let E=null,P=b.isPointLight===!0?C.customDistanceMaterial:C.customDepthMaterial;if(P!==void 0)E=P;else if(E=b.isPointLight===!0?l:o,i.localClippingEnabled&&v.clipShadows===!0&&Array.isArray(v.clippingPlanes)&&v.clippingPlanes.length!==0||v.displacementMap&&v.displacementScale!==0||v.alphaMap&&v.alphaTest>0||v.map&&v.alphaTest>0||v.alphaToCoverage===!0){let I=E.uuid,F=v.uuid,L=c[I];L===void 0&&(L={},c[I]=L);let V=L[F];V===void 0&&(V=E.clone(),L[F]=V,v.addEventListener("dispose",A)),E=V}if(E.visible=v.visible,E.wireframe=v.wireframe,D===Rs?E.side=v.shadowSide!==null?v.shadowSide:v.side:E.side=v.shadowSide!==null?v.shadowSide:d[v.side],E.alphaMap=v.alphaMap,E.alphaTest=v.alphaToCoverage===!0?.5:v.alphaTest,E.map=v.map,E.clipShadows=v.clipShadows,E.clippingPlanes=v.clippingPlanes,E.clipIntersection=v.clipIntersection,E.displacementMap=v.displacementMap,E.displacementScale=v.displacementScale,E.displacementBias=v.displacementBias,E.wireframeLinewidth=v.wireframeLinewidth,E.linewidth=v.linewidth,b.isPointLight===!0&&E.isMeshDistanceMaterial===!0){let I=i.properties.get(E);I.light=b}return E}function M(C,v,b,D,E,P){if(C.visible===!1)return;if(C.layers.test(E)&&(C.isMesh||C.isLine||C.isPoints)&&(C.castShadow||C.receiveShadow&&P===Rs)&&(!C.frustumCulled||C.intersectsFrustum(n))){C.modelViewMatrix.multiplyMatrices(b.matrixWorldInverse,C.matrixWorld);let L=t.update(C),V=C.material;if(Array.isArray(V)){let G=L.groups;for(let H=0,st=G.length;H<st;H++){let q=G[H],Q=V[q.materialIndex];if(Q&&Q.visible){let it=w(C,Q,D,P);C.onBeforeShadow(i,C,v,b,L,it,q),i.renderBufferDirect(b,null,L,it,C,q),C.onAfterShadow(i,C,v,b,L,it,q)}}}else if(V.visible){let G=w(C,V,D,P);C.onBeforeShadow(i,C,v,b,L,G,null),i.renderBufferDirect(b,null,L,G,C,null),C.onAfterShadow(i,C,v,b,L,G,null)}}let F=C.children;for(let L=0,V=F.length;L<V;L++)M(F[L],v,b,D,E,P)}function A(C){C.target.removeEventListener("dispose",A);for(let b in c){let D=c[b],E=C.target.uuid;E in D&&(D[E].dispose(),delete D[E])}}}function xx(i,t){function e(){let U=!1,nt=new re,N=null,Z=new re(0,0,0,0);return{setMask:function(K){N!==K&&!U&&(i.colorMask(K,K,K,K),N=K)},setLocked:function(K){U=K},setClear:function(K,lt,ft,Nt,at){at===!0&&(K*=Nt,lt*=Nt,ft*=Nt),nt.set(K,lt,ft,Nt),Z.equals(nt)===!1&&(i.clearColor(K,lt,ft,Nt),Z.copy(nt))},reset:function(){U=!1,N=null,Z.set(-1,0,0,0)}}}function n(){let U=!1,nt=!1,N=null,Z=null,K=null;return{setReversed:function(lt){if(nt!==lt){let ft=t.get("EXT_clip_control");lt?ft.clipControlEXT(ft.LOWER_LEFT_EXT,ft.ZERO_TO_ONE_EXT):ft.clipControlEXT(ft.LOWER_LEFT_EXT,ft.NEGATIVE_ONE_TO_ONE_EXT),nt=lt;let Nt=K;K=null,this.setClear(Nt)}},getReversed:function(){return nt},setTest:function(lt){lt?gt(i.DEPTH_TEST):Bt(i.DEPTH_TEST)},setMask:function(lt){N!==lt&&!U&&(i.depthMask(lt),N=lt)},setFunc:function(lt){if(nt&&(lt=Vu[lt]),Z!==lt){switch(lt){case wa:i.depthFunc(i.NEVER);break;case Ea:i.depthFunc(i.ALWAYS);break;case Aa:i.depthFunc(i.LESS);break;case _s:i.depthFunc(i.LEQUAL);break;case Ta:i.depthFunc(i.EQUAL);break;case Ca:i.depthFunc(i.GEQUAL);break;case Ra:i.depthFunc(i.GREATER);break;case Pa:i.depthFunc(i.NOTEQUAL);break;default:i.depthFunc(i.LEQUAL)}Z=lt}},setLocked:function(lt){U=lt},setClear:function(lt){K!==lt&&(K=lt,nt&&(lt=1-lt),i.clearDepth(lt))},reset:function(){U=!1,N=null,Z=null,K=null,nt=!1}}}function s(){let U=!1,nt=null,N=null,Z=null,K=null,lt=null,ft=null,Nt=null,at=null;return{setTest:function(At){U||(At?gt(i.STENCIL_TEST):Bt(i.STENCIL_TEST))},setMask:function(At){nt!==At&&!U&&(i.stencilMask(At),nt=At)},setFunc:function(At,kt,xt){(N!==At||Z!==kt||K!==xt)&&(i.stencilFunc(At,kt,xt),N=At,Z=kt,K=xt)},setOp:function(At,kt,xt){(lt!==At||ft!==kt||Nt!==xt)&&(i.stencilOp(At,kt,xt),lt=At,ft=kt,Nt=xt)},setLocked:function(At){U=At},setClear:function(At){at!==At&&(i.clearStencil(At),at=At)},reset:function(){U=!1,nt=null,N=null,Z=null,K=null,lt=null,ft=null,Nt=null,at=null}}}let r=new e,a=new n,o=new s,l={},c=new WeakMap,h={},d={},u={},m=new WeakMap,p=[],x=null,f=!1,_=null,y=null,w=null,M=null,A=null,C=null,v=null,b=new Ht(0,0,0),D=0,E=!1,P=null,I=null,F=null,L=null,V=null,G=i.getParameter(i.MAX_COMBINED_TEXTURE_IMAGE_UNITS),H=!1,st=0,q=i.getParameter(i.VERSION);q.indexOf("WebGL")!==-1?(st=parseFloat(/^WebGL (\d)/.exec(q)[1]),H=st>=1):q.indexOf("OpenGL ES")!==-1&&(st=parseFloat(/^OpenGL ES (\d)/.exec(q)[1]),H=st>=2);let Q=null,it={},St=i.getParameter(i.SCISSOR_BOX),Ot=i.getParameter(i.VIEWPORT),tt=new re().fromArray(St),dt=new re().fromArray(Ot);function Mt(U,nt,N,Z){let K=new Uint8Array(4),lt=i.createTexture();i.bindTexture(U,lt),i.texParameteri(U,i.TEXTURE_MIN_FILTER,i.NEAREST),i.texParameteri(U,i.TEXTURE_MAG_FILTER,i.NEAREST);for(let ft=0;ft<N;ft++)U===i.TEXTURE_3D||U===i.TEXTURE_2D_ARRAY?i.texImage3D(nt,0,i.RGBA,1,1,Z,0,i.RGBA,i.UNSIGNED_BYTE,K):i.texImage2D(nt+ft,0,i.RGBA,1,1,0,i.RGBA,i.UNSIGNED_BYTE,K);return lt}let Pt={};Pt[i.TEXTURE_2D]=Mt(i.TEXTURE_2D,i.TEXTURE_2D,1),Pt[i.TEXTURE_CUBE_MAP]=Mt(i.TEXTURE_CUBE_MAP,i.TEXTURE_CUBE_MAP_POSITIVE_X,6),Pt[i.TEXTURE_2D_ARRAY]=Mt(i.TEXTURE_2D_ARRAY,i.TEXTURE_2D_ARRAY,1,1),Pt[i.TEXTURE_3D]=Mt(i.TEXTURE_3D,i.TEXTURE_3D,1,1),r.setClear(0,0,0,1),a.setClear(1),o.setClear(0),gt(i.DEPTH_TEST),a.setFunc(_s),Se(!1),le(Jl),gt(i.CULL_FACE),de(Gi);function gt(U){h[U]!==!0&&(i.enable(U),h[U]=!0)}function Bt(U){h[U]!==!1&&(i.disable(U),h[U]=!1)}function oe(U,nt){return u[U]!==nt?(i.bindFramebuffer(U,nt),u[U]=nt,U===i.DRAW_FRAMEBUFFER&&(u[i.FRAMEBUFFER]=nt),U===i.FRAMEBUFFER&&(u[i.DRAW_FRAMEBUFFER]=nt),!0):!1}function It(U,nt){let N=p,Z=!1;if(U){N=m.get(nt),N===void 0&&(N=[],m.set(nt,N));let K=U.textures;if(N.length!==K.length||N[0]!==i.COLOR_ATTACHMENT0){for(let lt=0,ft=K.length;lt<ft;lt++)N[lt]=i.COLOR_ATTACHMENT0+lt;N.length=K.length,Z=!0}}else N[0]!==i.BACK&&(N[0]=i.BACK,Z=!0);Z&&i.drawBuffers(N)}function jt(U){return x!==U?(i.useProgram(U),x=U,!0):!1}let Kt={[Wi]:i.FUNC_ADD,[hu]:i.FUNC_SUBTRACT,[uu]:i.FUNC_REVERSE_SUBTRACT};Kt[du]=i.MIN,Kt[fu]=i.MAX;let Dt={[pu]:i.ZERO,[mu]:i.ONE,[gu]:i.SRC_COLOR,[tc]:i.SRC_ALPHA,[Su]:i.SRC_ALPHA_SATURATE,[yu]:i.DST_COLOR,[xu]:i.DST_ALPHA,[_u]:i.ONE_MINUS_SRC_COLOR,[ec]:i.ONE_MINUS_SRC_ALPHA,[bu]:i.ONE_MINUS_DST_COLOR,[vu]:i.ONE_MINUS_DST_ALPHA,[Mu]:i.CONSTANT_COLOR,[wu]:i.ONE_MINUS_CONSTANT_COLOR,[Eu]:i.CONSTANT_ALPHA,[Au]:i.ONE_MINUS_CONSTANT_ALPHA};function de(U,nt,N,Z,K,lt,ft,Nt,at,At){if(U===Gi){f===!0&&(Bt(i.BLEND),f=!1);return}if(f===!1&&(gt(i.BLEND),f=!0),U!==cu){if(U!==_||At!==E){if((y!==Wi||A!==Wi)&&(i.blendEquation(i.FUNC_ADD),y=Wi,A=Wi),At)switch(U){case Ps:i.blendFuncSeparate(i.ONE,i.ONE_MINUS_SRC_ALPHA,i.ONE,i.ONE_MINUS_SRC_ALPHA);break;case jl:i.blendFunc(i.ONE,i.ONE);break;case Kl:i.blendFuncSeparate(i.ZERO,i.ONE_MINUS_SRC_COLOR,i.ZERO,i.ONE);break;case Ql:i.blendFuncSeparate(i.DST_COLOR,i.ONE_MINUS_SRC_ALPHA,i.ZERO,i.ONE);break;default:zt("WebGLState: Invalid blending: ",U);break}else switch(U){case Ps:i.blendFuncSeparate(i.SRC_ALPHA,i.ONE_MINUS_SRC_ALPHA,i.ONE,i.ONE_MINUS_SRC_ALPHA);break;case jl:i.blendFuncSeparate(i.SRC_ALPHA,i.ONE,i.ONE,i.ONE);break;case Kl:zt("WebGLState: SubtractiveBlending requires material.premultipliedAlpha = true");break;case Ql:zt("WebGLState: MultiplyBlending requires material.premultipliedAlpha = true");break;default:zt("WebGLState: Invalid blending: ",U);break}w=null,M=null,C=null,v=null,b.set(0,0,0),D=0,_=U,E=At}return}K=K||nt,lt=lt||N,ft=ft||Z,(nt!==y||K!==A)&&(i.blendEquationSeparate(Kt[nt],Kt[K]),y=nt,A=K),(N!==w||Z!==M||lt!==C||ft!==v)&&(i.blendFuncSeparate(Dt[N],Dt[Z],Dt[lt],Dt[ft]),w=N,M=Z,C=lt,v=ft),(Nt.equals(b)===!1||at!==D)&&(i.blendColor(Nt.r,Nt.g,Nt.b,at),b.copy(Nt),D=at),_=U,E=!1}function ne(U,nt){U.side===pn?Bt(i.CULL_FACE):gt(i.CULL_FACE);let N=U.side===Ve;nt&&(N=!N),Se(N),U.blending===Ps&&U.transparent===!1?de(Gi):de(U.blending,U.blendEquation,U.blendSrc,U.blendDst,U.blendEquationAlpha,U.blendSrcAlpha,U.blendDstAlpha,U.blendColor,U.blendAlpha,U.premultipliedAlpha),a.setFunc(U.depthFunc),a.setTest(U.depthTest),a.setMask(U.depthWrite),r.setMask(U.colorWrite);let Z=U.stencilWrite;o.setTest(Z),Z&&(o.setMask(U.stencilWriteMask),o.setFunc(U.stencilFunc,U.stencilRef,U.stencilFuncMask),o.setOp(U.stencilFail,U.stencilZFail,U.stencilZPass)),ve(U.polygonOffset,U.polygonOffsetFactor,U.polygonOffsetUnits),U.alphaToCoverage===!0?gt(i.SAMPLE_ALPHA_TO_COVERAGE):Bt(i.SAMPLE_ALPHA_TO_COVERAGE)}function Se(U){P!==U&&(U?i.frontFace(i.CW):i.frontFace(i.CCW),P=U)}function le(U){U!==au?(gt(i.CULL_FACE),U!==I&&(U===Jl?i.cullFace(i.BACK):U===ou?i.cullFace(i.FRONT):i.cullFace(i.FRONT_AND_BACK))):Bt(i.CULL_FACE),I=U}function Re(U){U!==F&&(H&&i.lineWidth(U),F=U)}function ve(U,nt,N){U?(gt(i.POLYGON_OFFSET_FILL),(L!==nt||V!==N)&&(L=nt,V=N,a.getReversed()&&(nt=-nt,N=-N),i.polygonOffset(nt,N))):Bt(i.POLYGON_OFFSET_FILL)}function Me(U){U?gt(i.SCISSOR_TEST):Bt(i.SCISSOR_TEST)}function we(U){U===void 0&&(U=i.TEXTURE0+G-1),Q!==U&&(i.activeTexture(U),Q=U)}function Ee(U,nt,N){N===void 0&&(Q===null?N=i.TEXTURE0+G-1:N=Q);let Z=it[N];Z===void 0&&(Z={type:void 0,texture:void 0},it[N]=Z),(Z.type!==U||Z.texture!==nt)&&(Q!==N&&(i.activeTexture(N),Q=N),i.bindTexture(U,nt||Pt[U]),Z.type=U,Z.texture=nt)}function k(){let U=it[Q];U!==void 0&&U.type!==void 0&&(i.bindTexture(U.type,null),U.type=void 0,U.texture=void 0)}function pe(){try{i.compressedTexImage2D(...arguments)}catch(U){zt("WebGLState:",U)}}function Xt(){try{i.compressedTexImage3D(...arguments)}catch(U){zt("WebGLState:",U)}}function ie(){try{i.texSubImage2D(...arguments)}catch(U){zt("WebGLState:",U)}}function pt(){try{i.texSubImage3D(...arguments)}catch(U){zt("WebGLState:",U)}}function me(){try{i.compressedTexSubImage2D(...arguments)}catch(U){zt("WebGLState:",U)}}function $(){try{i.compressedTexSubImage3D(...arguments)}catch(U){zt("WebGLState:",U)}}function rt(){try{i.texStorage2D(...arguments)}catch(U){zt("WebGLState:",U)}}function R(){try{i.texStorage3D(...arguments)}catch(U){zt("WebGLState:",U)}}function S(){try{i.texImage2D(...arguments)}catch(U){zt("WebGLState:",U)}}function z(){try{i.texImage3D(...arguments)}catch(U){zt("WebGLState:",U)}}function ot(U){return d[U]!==void 0?d[U]:i.getParameter(U)}function et(U,nt){d[U]!==nt&&(i.pixelStorei(U,nt),d[U]=nt)}function ct(U){tt.equals(U)===!1&&(i.scissor(U.x,U.y,U.z,U.w),tt.copy(U))}function ht(U){dt.equals(U)===!1&&(i.viewport(U.x,U.y,U.z,U.w),dt.copy(U))}function J(U,nt){let N=c.get(nt);N===void 0&&(N=new WeakMap,c.set(nt,N));let Z=N.get(U);Z===void 0&&(Z=i.getUniformBlockIndex(nt,U.name),i.uniformBlockBinding(nt,Z,Z),N.set(U,Z))}function j(U,nt,N){let K=c.get(nt).get(U);l[K]!==N&&(i.bindBufferBase(i.UNIFORM_BUFFER,K,N),l[K]=N)}function ut(){i.disable(i.BLEND),i.disable(i.CULL_FACE),i.disable(i.DEPTH_TEST),i.disable(i.POLYGON_OFFSET_FILL),i.disable(i.SCISSOR_TEST),i.disable(i.STENCIL_TEST),i.disable(i.SAMPLE_ALPHA_TO_COVERAGE),i.blendEquation(i.FUNC_ADD),i.blendFunc(i.ONE,i.ZERO),i.blendFuncSeparate(i.ONE,i.ZERO,i.ONE,i.ZERO),i.blendColor(0,0,0,0),i.colorMask(!0,!0,!0,!0),i.clearColor(0,0,0,0),i.depthMask(!0),i.depthFunc(i.LESS),a.setReversed(!1),i.clearDepth(1),i.stencilMask(4294967295),i.stencilFunc(i.ALWAYS,0,4294967295),i.stencilOp(i.KEEP,i.KEEP,i.KEEP),i.clearStencil(0),i.cullFace(i.BACK),i.frontFace(i.CCW),i.polygonOffset(0,0),i.activeTexture(i.TEXTURE0),i.bindFramebuffer(i.FRAMEBUFFER,null),i.bindFramebuffer(i.DRAW_FRAMEBUFFER,null),i.bindFramebuffer(i.READ_FRAMEBUFFER,null),i.useProgram(null),i.lineWidth(1),i.scissor(0,0,i.canvas.width,i.canvas.height),i.viewport(0,0,i.canvas.width,i.canvas.height),i.pixelStorei(i.PACK_ALIGNMENT,4),i.pixelStorei(i.UNPACK_ALIGNMENT,4),i.pixelStorei(i.UNPACK_FLIP_Y_WEBGL,!1),i.pixelStorei(i.UNPACK_PREMULTIPLY_ALPHA_WEBGL,!1),i.pixelStorei(i.UNPACK_COLORSPACE_CONVERSION_WEBGL,i.BROWSER_DEFAULT_WEBGL),i.pixelStorei(i.PACK_ROW_LENGTH,0),i.pixelStorei(i.PACK_SKIP_PIXELS,0),i.pixelStorei(i.PACK_SKIP_ROWS,0),i.pixelStorei(i.UNPACK_ROW_LENGTH,0),i.pixelStorei(i.UNPACK_IMAGE_HEIGHT,0),i.pixelStorei(i.UNPACK_SKIP_PIXELS,0),i.pixelStorei(i.UNPACK_SKIP_ROWS,0),i.pixelStorei(i.UNPACK_SKIP_IMAGES,0),h={},d={},Q=null,it={},u={},l={},m=new WeakMap,p=[],x=null,f=!1,_=null,y=null,w=null,M=null,A=null,C=null,v=null,b=new Ht(0,0,0),D=0,E=!1,P=null,I=null,F=null,L=null,V=null,tt.set(0,0,i.canvas.width,i.canvas.height),dt.set(0,0,i.canvas.width,i.canvas.height),r.reset(),a.reset(),o.reset()}return{buffers:{color:r,depth:a,stencil:o},enable:gt,disable:Bt,bindFramebuffer:oe,drawBuffers:It,useProgram:jt,setBlending:de,setMaterial:ne,setFlipSided:Se,setCullFace:le,setLineWidth:Re,setPolygonOffset:ve,setScissorTest:Me,activeTexture:we,bindTexture:Ee,unbindTexture:k,compressedTexImage2D:pe,compressedTexImage3D:Xt,texImage2D:S,texImage3D:z,pixelStorei:et,getParameter:ot,updateUBOMapping:J,uniformBlockBinding:j,texStorage2D:rt,texStorage3D:R,texSubImage2D:ie,texSubImage3D:pt,compressedTexSubImage2D:me,compressedTexSubImage3D:$,scissor:ct,viewport:ht,reset:ut}}function vx(i,t,e,n,s,r,a){let o=t.has("WEBGL_multisampled_render_to_texture")?t.get("WEBGL_multisampled_render_to_texture"):null,l=typeof navigator>"u"?!1:/OculusBrowser/g.test(navigator.userAgent),c=new Ft,h=new WeakMap,d=new Set,u,m=new WeakMap,p=new Set,x=new FinalizationRegistry(R=>p.delete(R)),f=!1;try{f=typeof OffscreenCanvas<"u"&&new OffscreenCanvas(1,1).getContext("2d")!==null}catch{}function _(R,S){return f?new OffscreenCanvas(R,S):er("canvas")}function y(R,S,z){let ot=1,et=rt(R);if((et.width>z||et.height>z)&&(ot=z/Math.max(et.width,et.height)),ot<1)if(typeof HTMLImageElement<"u"&&R instanceof HTMLImageElement||typeof HTMLCanvasElement<"u"&&R instanceof HTMLCanvasElement||typeof ImageBitmap<"u"&&R instanceof ImageBitmap||typeof VideoFrame<"u"&&R instanceof VideoFrame){let ct=Math.floor(ot*et.width),ht=Math.floor(ot*et.height);u===void 0&&(u=_(ct,ht));let J=S?_(ct,ht):u;return J.width=ct,J.height=ht,J.getContext("2d").drawImage(R,0,0,ct,ht),Ut("WebGLRenderer: Texture has been resized from ("+et.width+"x"+et.height+") to ("+ct+"x"+ht+")."),J}else return"data"in R&&Ut("WebGLRenderer: Image in DataTexture is too big ("+et.width+"x"+et.height+")."),R;return R}function w(R){return R.generateMipmaps}function M(R){i.generateMipmap(R)}function A(R){return R.isWebGLCubeRenderTarget?i.TEXTURE_CUBE_MAP:R.isWebGL3DRenderTarget?i.TEXTURE_3D:R.isWebGLArrayRenderTarget||R.isCompressedArrayTexture?i.TEXTURE_2D_ARRAY:i.TEXTURE_2D}function C(R,S,z,ot,et,ct=!1){if(R!==null){if(i[R]!==void 0)return i[R];Ut("WebGLRenderer: Attempt to use non-existing WebGL internal format '"+R+"'")}let ht;ot&&(ht=t.get("EXT_texture_norm16"),ht||Ut("WebGLRenderer: Unable to use normalized textures without EXT_texture_norm16 extension"));let J=S;if(S===i.RED&&(z===i.FLOAT&&(J=i.R32F),z===i.HALF_FLOAT&&(J=i.R16F),z===i.UNSIGNED_BYTE&&(J=i.R8),z===i.UNSIGNED_SHORT&&ht&&(J=ht.R16_EXT),z===i.SHORT&&ht&&(J=ht.R16_SNORM_EXT)),S===i.RED_INTEGER&&(z===i.UNSIGNED_BYTE&&(J=i.R8UI),z===i.UNSIGNED_SHORT&&(J=i.R16UI),z===i.UNSIGNED_INT&&(J=i.R32UI),z===i.BYTE&&(J=i.R8I),z===i.SHORT&&(J=i.R16I),z===i.INT&&(J=i.R32I)),S===i.RG&&(z===i.FLOAT&&(J=i.RG32F),z===i.HALF_FLOAT&&(J=i.RG16F),z===i.UNSIGNED_BYTE&&(J=i.RG8),z===i.UNSIGNED_SHORT&&ht&&(J=ht.RG16_EXT),z===i.SHORT&&ht&&(J=ht.RG16_SNORM_EXT)),S===i.RG_INTEGER&&(z===i.UNSIGNED_BYTE&&(J=i.RG8UI),z===i.UNSIGNED_SHORT&&(J=i.RG16UI),z===i.UNSIGNED_INT&&(J=i.RG32UI),z===i.BYTE&&(J=i.RG8I),z===i.SHORT&&(J=i.RG16I),z===i.INT&&(J=i.RG32I)),S===i.RGB_INTEGER&&(z===i.UNSIGNED_BYTE&&(J=i.RGB8UI),z===i.UNSIGNED_SHORT&&(J=i.RGB16UI),z===i.UNSIGNED_INT&&(J=i.RGB32UI),z===i.BYTE&&(J=i.RGB8I),z===i.SHORT&&(J=i.RGB16I),z===i.INT&&(J=i.RGB32I)),S===i.RGBA_INTEGER&&(z===i.UNSIGNED_BYTE&&(J=i.RGBA8UI),z===i.UNSIGNED_SHORT&&(J=i.RGBA16UI),z===i.UNSIGNED_INT&&(J=i.RGBA32UI),z===i.BYTE&&(J=i.RGBA8I),z===i.SHORT&&(J=i.RGBA16I),z===i.INT&&(J=i.RGBA32I)),S===i.RGB&&(z===i.UNSIGNED_SHORT&&ht&&(J=ht.RGB16_EXT),z===i.SHORT&&ht&&(J=ht.RGB16_SNORM_EXT),z===i.UNSIGNED_INT_5_9_9_9_REV&&(J=i.RGB9_E5),z===i.UNSIGNED_INT_10F_11F_11F_REV&&(J=i.R11F_G11F_B10F)),S===i.RGBA){let j=ct?tr:Zt.getTransfer(et);z===i.FLOAT&&(J=i.RGBA32F),z===i.HALF_FLOAT&&(J=i.RGBA16F),z===i.UNSIGNED_BYTE&&(J=j===se?i.SRGB8_ALPHA8:i.RGBA8),z===i.UNSIGNED_SHORT&&ht&&(J=ht.RGBA16_EXT),z===i.SHORT&&ht&&(J=ht.RGBA16_SNORM_EXT),z===i.UNSIGNED_SHORT_4_4_4_4&&(J=i.RGBA4),z===i.UNSIGNED_SHORT_5_5_5_1&&(J=i.RGB5_A1)}return(J===i.R16F||J===i.R32F||J===i.RG16F||J===i.RG32F||J===i.RGBA16F||J===i.RGBA32F)&&t.get("EXT_color_buffer_float"),J}function v(R,S){let z;return R?S===null||S===Ln||S===Xi?z=i.DEPTH24_STENCIL8:S===yn?z=i.DEPTH32F_STENCIL8:S===Ls&&(z=i.DEPTH24_STENCIL8,Ut("DepthTexture: 16 bit depth attachment is not supported with stencil. Using 24-bit attachment.")):S===null||S===Ln||S===Xi?z=i.DEPTH_COMPONENT24:S===yn?z=i.DEPTH_COMPONENT32F:S===Ls&&(z=i.DEPTH_COMPONENT16),z}function b(R,S){return w(R)===!0||R.isFramebufferTexture&&R.minFilter!==Be&&R.minFilter!==en?Math.log2(Math.max(S.width,S.height))+1:R.mipmaps.length>0?R.mipmaps.length:R.isCompressedTexture&&Array.isArray(R.image)?S.mipmaps.length:1}function D(R){let S=new WeakRef(R);n.get(R).__ref=S,p.add(S),x.register(R,S,S)}function E(R){let S=n.get(R).__ref;S!==void 0&&(p.delete(S),x.unregister(S))}function P(R){F(R.target)}function I(R){L(R.target)}function F(R){R.removeEventListener("dispose",P),E(R),G(R),R.isVideoTexture&&h.delete(R),R.isHTMLTexture&&d.delete(R)}function L(R){R.removeEventListener("dispose",I),E(R),st(R)}function V(){for(let R of p){let S=R.deref();S!==void 0&&(S.isRenderTarget===!0?L(S):F(S))}p.clear(),d.clear()}function G(R){let S=n.get(R);if(S.__webglInit===void 0)return;let z=R.source,ot=m.get(z);if(ot){let et=ot[S.__cacheKey];et.usedTimes--,et.usedTimes===0&&H(R),Object.keys(ot).length===0&&m.delete(z)}n.remove(R)}function H(R){let S=n.get(R);i.deleteTexture(S.__webglTexture);let z=R.source,ot=m.get(z);delete ot[S.__cacheKey],a.memory.textures--}function st(R){let S=n.get(R);S.__depthDisposeCallback&&S.__depthDisposeCallback();let z=R.depthTexture;if(z&&z.renderTarget===R&&F(z),R.isWebGLCubeRenderTarget)for(let et=0;et<6;et++){if(Array.isArray(S.__webglFramebuffer[et]))for(let ct=0;ct<S.__webglFramebuffer[et].length;ct++)i.deleteFramebuffer(S.__webglFramebuffer[et][ct]);else i.deleteFramebuffer(S.__webglFramebuffer[et]);S.__webglDepthbuffer&&i.deleteRenderbuffer(S.__webglDepthbuffer[et])}else{if(Array.isArray(S.__webglFramebuffer))for(let et=0;et<S.__webglFramebuffer.length;et++)i.deleteFramebuffer(S.__webglFramebuffer[et]);else i.deleteFramebuffer(S.__webglFramebuffer);if(S.__webglDepthbuffer&&i.deleteRenderbuffer(S.__webglDepthbuffer),S.__webglMultisampledFramebuffer&&i.deleteFramebuffer(S.__webglMultisampledFramebuffer),S.__webglColorRenderbuffer)for(let et=0;et<S.__webglColorRenderbuffer.length;et++)S.__webglColorRenderbuffer[et]&&i.deleteRenderbuffer(S.__webglColorRenderbuffer[et]);S.__webglDepthRenderbuffer&&i.deleteRenderbuffer(S.__webglDepthRenderbuffer)}let ot=R.textures;for(let et=0,ct=ot.length;et<ct;et++){let ht=n.get(ot[et]);ht.__webglTexture&&(i.deleteTexture(ht.__webglTexture),a.memory.textures--),n.remove(ot[et])}n.remove(R)}let q=0;function Q(){q=0}function it(){return q}function St(R){q=R}function Ot(){let R=q;return R>=s.maxTextures&&Ut("WebGLTextures: Trying to use "+(R+1)+" texture units while this GPU supports only "+s.maxTextures),q+=1,R}function tt(R){let S=[];return S.push(R.wrapS),S.push(R.wrapT),S.push(R.wrapR||0),S.push(R.magFilter),S.push(R.minFilter),S.push(R.anisotropy),S.push(R.internalFormat),S.push(R.format),S.push(R.type),S.push(R.generateMipmaps),S.push(R.mipmapsAutoUpdate),S.push(R.premultiplyAlpha),S.push(R.flipY),S.push(R.unpackAlignment),S.push(R.colorSpace),S.join()}function dt(R,S){let z=n.get(R);if(R.isVideoTexture&&me(R),R.isRenderTargetTexture===!1&&R.isExternalTexture!==!0&&R.version>0&&z.__version!==R.version){let ot=R.image;if(ot===null)Ut("WebGLRenderer: Texture marked for update but no image data found.");else if(ot.complete===!1)Ut("WebGLRenderer: Texture marked for update but image is incomplete");else{ne(z,R,S);return}}else R.isExternalTexture&&(z.__webglTexture=R.sourceTexture?R.sourceTexture:null);e.bindTexture(i.TEXTURE_2D,z.__webglTexture,i.TEXTURE0+S)}function Mt(R,S){let z=n.get(R);if(R.isRenderTargetTexture===!1&&R.version>0&&z.__version!==R.version){ne(z,R,S);return}else R.isExternalTexture&&(z.__webglTexture=R.sourceTexture?R.sourceTexture:null);e.bindTexture(i.TEXTURE_2D_ARRAY,z.__webglTexture,i.TEXTURE0+S)}function Pt(R,S){let z=n.get(R);if(R.isRenderTargetTexture===!1&&R.version>0&&z.__version!==R.version){ne(z,R,S);return}e.bindTexture(i.TEXTURE_3D,z.__webglTexture,i.TEXTURE0+S)}function gt(R,S){let z=n.get(R);if(R.version>0&&z.__version!==R.version){Se(z,R,S);return}e.bindTexture(i.TEXTURE_CUBE_MAP,z.__webglTexture,i.TEXTURE0+S)}let Bt={[Ia]:i.REPEAT,[Bn]:i.CLAMP_TO_EDGE,[La]:i.MIRRORED_REPEAT},oe={[Be]:i.NEAREST,[Ru]:i.NEAREST_MIPMAP_NEAREST,[Rr]:i.NEAREST_MIPMAP_LINEAR,[en]:i.LINEAR,[ro]:i.LINEAR_MIPMAP_NEAREST,[si]:i.LINEAR_MIPMAP_LINEAR},It={[Du]:i.NEVER,[_c]:i.ALWAYS,[Nu]:i.LESS,[mc]:i.LEQUAL,[Uu]:i.EQUAL,[gc]:i.GEQUAL,[Fu]:i.GREATER,[Ou]:i.NOTEQUAL};function jt(R,S){if(S.type===yn&&t.has("OES_texture_float_linear")===!1&&(S.magFilter===en||S.magFilter===ro||S.magFilter===Rr||S.magFilter===si||S.minFilter===en||S.minFilter===ro||S.minFilter===Rr||S.minFilter===si)&&Ut("WebGLRenderer: Unable to use linear filtering with floating point textures. OES_texture_float_linear not supported on this device."),i.texParameteri(R,i.TEXTURE_WRAP_S,Bt[S.wrapS]),i.texParameteri(R,i.TEXTURE_WRAP_T,Bt[S.wrapT]),(R===i.TEXTURE_3D||R===i.TEXTURE_2D_ARRAY)&&i.texParameteri(R,i.TEXTURE_WRAP_R,Bt[S.wrapR]),i.texParameteri(R,i.TEXTURE_MAG_FILTER,oe[S.magFilter]),i.texParameteri(R,i.TEXTURE_MIN_FILTER,oe[S.minFilter]),S.compareFunction&&(i.texParameteri(R,i.TEXTURE_COMPARE_MODE,i.COMPARE_REF_TO_TEXTURE),i.texParameteri(R,i.TEXTURE_COMPARE_FUNC,It[S.compareFunction])),t.has("EXT_texture_filter_anisotropic")===!0){if(S.magFilter===Be||S.minFilter!==Rr&&S.minFilter!==si||S.type===yn&&t.has("OES_texture_float_linear")===!1)return;if(S.anisotropy>1||n.get(S).__currentAnisotropy){let z=t.get("EXT_texture_filter_anisotropic");i.texParameterf(R,z.TEXTURE_MAX_ANISOTROPY_EXT,Math.min(S.anisotropy,s.getMaxAnisotropy())),n.get(S).__currentAnisotropy=S.anisotropy}}}function Kt(R,S){let z=!1;R.__webglInit===void 0&&(R.__webglInit=!0,S.addEventListener("dispose",P),D(S));let ot=S.source,et=m.get(ot);et===void 0&&(et={},m.set(ot,et));let ct=tt(S);if(ct!==R.__cacheKey){et[ct]===void 0&&(et[ct]={texture:i.createTexture(),usedTimes:0},a.memory.textures++,z=!0),et[ct].usedTimes++;let ht=et[R.__cacheKey];ht!==void 0&&(et[R.__cacheKey].usedTimes--,ht.usedTimes===0&&H(S)),R.__cacheKey=ct,R.__webglTexture=et[ct].texture}return z}function Dt(R,S,z){return Math.floor(Math.floor(R/z)/S)}function de(R,S,z,ot){let ct=R.updateRanges;if(ct.length===0)e.texSubImage2D(i.TEXTURE_2D,0,0,0,S.width,S.height,z,ot,S.data);else{ct.sort((U,nt)=>U.start-nt.start);let ht=0;for(let U=1;U<ct.length;U++){let nt=ct[ht],N=ct[U],Z=nt.start+nt.count,K=Dt(N.start,S.width,4),lt=Dt(nt.start,S.width,4);N.start<=Z+1&&K===lt&&Dt(N.start+N.count-1,S.width,4)===K?nt.count=Math.max(nt.count,N.start+N.count-nt.start):(++ht,ct[ht]=N)}ct.length=ht+1;let J=e.getParameter(i.UNPACK_ROW_LENGTH),j=e.getParameter(i.UNPACK_SKIP_PIXELS),ut=e.getParameter(i.UNPACK_SKIP_ROWS);e.pixelStorei(i.UNPACK_ROW_LENGTH,S.width);for(let U=0,nt=ct.length;U<nt;U++){let N=ct[U],Z=Math.floor(N.start/4),K=Math.ceil(N.count/4),lt=Z%S.width,ft=Math.floor(Z/S.width),Nt=K,at=1;e.pixelStorei(i.UNPACK_SKIP_PIXELS,lt),e.pixelStorei(i.UNPACK_SKIP_ROWS,ft),e.texSubImage2D(i.TEXTURE_2D,0,lt,ft,Nt,at,z,ot,S.data)}R.clearUpdateRanges(),e.pixelStorei(i.UNPACK_ROW_LENGTH,J),e.pixelStorei(i.UNPACK_SKIP_PIXELS,j),e.pixelStorei(i.UNPACK_SKIP_ROWS,ut)}}function ne(R,S,z){let ot=i.TEXTURE_2D;(S.isDataArrayTexture||S.isCompressedArrayTexture)&&(ot=i.TEXTURE_2D_ARRAY),S.isData3DTexture&&(ot=i.TEXTURE_3D);let et=Kt(R,S),ct=S.source;e.bindTexture(ot,R.__webglTexture,i.TEXTURE0+z);let ht=n.get(ct);if(ct.version!==ht.__version||et===!0){if(e.activeTexture(i.TEXTURE0+z),(typeof ImageBitmap<"u"&&S.image instanceof ImageBitmap)===!1){let at=Zt.getPrimaries(Zt.workingColorSpace),At=S.colorSpace===ai?null:Zt.getPrimaries(S.colorSpace),kt=S.colorSpace===ai||at===At?i.NONE:i.BROWSER_DEFAULT_WEBGL;e.pixelStorei(i.UNPACK_FLIP_Y_WEBGL,S.flipY),e.pixelStorei(i.UNPACK_PREMULTIPLY_ALPHA_WEBGL,S.premultiplyAlpha),e.pixelStorei(i.UNPACK_COLORSPACE_CONVERSION_WEBGL,kt)}e.pixelStorei(i.UNPACK_ALIGNMENT,S.unpackAlignment);let j=y(S.image,!1,s.maxTextureSize);j=$(S,j);let ut=r.convert(S.format,S.colorSpace),U=r.convert(S.type),nt=C(S.internalFormat,ut,U,S.normalized,S.colorSpace,S.isVideoTexture);jt(ot,S);let N,Z=S.mipmaps,K=S.isVideoTexture!==!0,lt=ht.__version===void 0||et===!0,ft=ct.dataReady,Nt=b(S,j);if(S.isDepthTexture)nt=v(S.format===ri,S.type),lt&&(K?e.texStorage2D(i.TEXTURE_2D,1,nt,j.width,j.height):e.texImage2D(i.TEXTURE_2D,0,nt,j.width,j.height,0,ut,U,null));else if(S.isDataTexture)if(Z.length>0){K&&lt&&e.texStorage2D(i.TEXTURE_2D,Nt,nt,Z[0].width,Z[0].height);for(let at=0,At=Z.length;at<At;at++)N=Z[at],K?ft&&e.texSubImage2D(i.TEXTURE_2D,at,0,0,N.width,N.height,ut,U,N.data):e.texImage2D(i.TEXTURE_2D,at,nt,N.width,N.height,0,ut,U,N.data);S.generateMipmaps=!1}else K?(lt&&e.texStorage2D(i.TEXTURE_2D,Nt,nt,j.width,j.height),ft&&de(S,j,ut,U)):e.texImage2D(i.TEXTURE_2D,0,nt,j.width,j.height,0,ut,U,j.data);else if(S.isCompressedTexture)if(S.isCompressedArrayTexture){K&&lt&&e.texStorage3D(i.TEXTURE_2D_ARRAY,Nt,nt,Z[0].width,Z[0].height,j.depth);for(let at=0,At=Z.length;at<At;at++)if(N=Z[at],S.format!==Nn)if(ut!==null)if(K){if(ft)if(S.layerUpdates.size>0){let kt=Tc(N.width,N.height,S.format,S.type);for(let xt of S.layerUpdates){let ae=N.data.subarray(xt*kt/N.data.BYTES_PER_ELEMENT,(xt+1)*kt/N.data.BYTES_PER_ELEMENT);e.compressedTexSubImage3D(i.TEXTURE_2D_ARRAY,at,0,0,xt,N.width,N.height,1,ut,ae)}}else e.compressedTexSubImage3D(i.TEXTURE_2D_ARRAY,at,0,0,0,N.width,N.height,j.depth,ut,N.data)}else e.compressedTexImage3D(i.TEXTURE_2D_ARRAY,at,nt,N.width,N.height,j.depth,0,N.data,0,0);else Ut("WebGLRenderer: Attempt to load unsupported compressed texture format in .uploadTexture()");else K?ft&&e.texSubImage3D(i.TEXTURE_2D_ARRAY,at,0,0,0,N.width,N.height,j.depth,ut,U,N.data):e.texImage3D(i.TEXTURE_2D_ARRAY,at,nt,N.width,N.height,j.depth,0,ut,U,N.data);S.layerUpdates.size>0&&S.clearLayerUpdates()}else{K&&lt&&e.texStorage2D(i.TEXTURE_2D,Nt,nt,Z[0].width,Z[0].height);for(let at=0,At=Z.length;at<At;at++)N=Z[at],S.format!==Nn?ut!==null?K?ft&&e.compressedTexSubImage2D(i.TEXTURE_2D,at,0,0,N.width,N.height,ut,N.data):e.compressedTexImage2D(i.TEXTURE_2D,at,nt,N.width,N.height,0,N.data):Ut("WebGLRenderer: Attempt to load unsupported compressed texture format in .uploadTexture()"):K?ft&&e.texSubImage2D(i.TEXTURE_2D,at,0,0,N.width,N.height,ut,U,N.data):e.texImage2D(i.TEXTURE_2D,at,nt,N.width,N.height,0,ut,U,N.data)}else if(S.isDataArrayTexture)if(K){if(lt&&e.texStorage3D(i.TEXTURE_2D_ARRAY,Nt,nt,j.width,j.height,j.depth),ft)if(S.layerUpdates.size>0){let at=Tc(j.width,j.height,S.format,S.type);for(let At of S.layerUpdates){let kt=j.data.subarray(At*at/j.data.BYTES_PER_ELEMENT,(At+1)*at/j.data.BYTES_PER_ELEMENT);e.texSubImage3D(i.TEXTURE_2D_ARRAY,0,0,0,At,j.width,j.height,1,ut,U,kt)}S.clearLayerUpdates()}else e.texSubImage3D(i.TEXTURE_2D_ARRAY,0,0,0,0,j.width,j.height,j.depth,ut,U,j.data)}else e.texImage3D(i.TEXTURE_2D_ARRAY,0,nt,j.width,j.height,j.depth,0,ut,U,j.data);else if(S.isData3DTexture)K?(lt&&e.texStorage3D(i.TEXTURE_3D,Nt,nt,j.width,j.height,j.depth),ft&&e.texSubImage3D(i.TEXTURE_3D,0,0,0,0,j.width,j.height,j.depth,ut,U,j.data)):e.texImage3D(i.TEXTURE_3D,0,nt,j.width,j.height,j.depth,0,ut,U,j.data);else if(S.isFramebufferTexture){if(lt)if(K)e.texStorage2D(i.TEXTURE_2D,Nt,nt,j.width,j.height);else{let at=j.width,At=j.height;for(let kt=0;kt<Nt;kt++)e.texImage2D(i.TEXTURE_2D,kt,nt,at,At,0,ut,U,null),at>>=1,At>>=1}}else if(S.isHTMLTexture){if("texElementImage2D"in i){let at=i.canvas;if(at.hasAttribute("layoutsubtree")||at.setAttribute("layoutsubtree","true"),j.parentNode!==at){at.appendChild(j),d.add(S),at.onpaint=At=>{let kt=At.changedElements;for(let xt of d)kt.includes(xt.image)&&(xt.needsUpdate=!0)},at.requestPaint();return}if(i.texElementImage2D.length===3)i.texElementImage2D(i.TEXTURE_2D,i.RGBA8,j);else{let kt=i.RGBA,xt=i.RGBA,ae=i.UNSIGNED_BYTE;i.texElementImage2D(i.TEXTURE_2D,0,kt,xt,ae,j)}i.texParameteri(i.TEXTURE_2D,i.TEXTURE_MIN_FILTER,i.LINEAR),i.texParameteri(i.TEXTURE_2D,i.TEXTURE_WRAP_S,i.CLAMP_TO_EDGE),i.texParameteri(i.TEXTURE_2D,i.TEXTURE_WRAP_T,i.CLAMP_TO_EDGE)}}else if(Z.length>0){if(K&&lt){let at=rt(Z[0]);e.texStorage2D(i.TEXTURE_2D,Nt,nt,at.width,at.height)}for(let at=0,At=Z.length;at<At;at++)N=Z[at],K?ft&&e.texSubImage2D(i.TEXTURE_2D,at,0,0,ut,U,N):e.texImage2D(i.TEXTURE_2D,at,nt,ut,U,N);S.generateMipmaps=!1}else if(K){if(lt){let at=rt(j);e.texStorage2D(i.TEXTURE_2D,Nt,nt,at.width,at.height)}ft&&e.texSubImage2D(i.TEXTURE_2D,0,0,0,ut,U,j)}else e.texImage2D(i.TEXTURE_2D,0,nt,ut,U,j);w(S)&&S.mipmapsAutoUpdate===!0&&M(ot),ht.__version=ct.version,S.onUpdate&&S.onUpdate(S)}R.__version=S.version}function Se(R,S,z){if(S.image.length!==6)return;let ot=Kt(R,S),et=S.source;e.bindTexture(i.TEXTURE_CUBE_MAP,R.__webglTexture,i.TEXTURE0+z);let ct=n.get(et);if(et.version!==ct.__version||ot===!0){e.activeTexture(i.TEXTURE0+z);let ht=Zt.getPrimaries(Zt.workingColorSpace),J=S.colorSpace===ai?null:Zt.getPrimaries(S.colorSpace),j=S.colorSpace===ai||ht===J?i.NONE:i.BROWSER_DEFAULT_WEBGL;e.pixelStorei(i.UNPACK_FLIP_Y_WEBGL,S.flipY),e.pixelStorei(i.UNPACK_PREMULTIPLY_ALPHA_WEBGL,S.premultiplyAlpha),e.pixelStorei(i.UNPACK_ALIGNMENT,S.unpackAlignment),e.pixelStorei(i.UNPACK_COLORSPACE_CONVERSION_WEBGL,j);let ut=S.isCompressedTexture||S.image[0].isCompressedTexture,U=S.image[0]&&S.image[0].isDataTexture,nt=[];for(let xt=0;xt<6;xt++)!ut&&!U?nt[xt]=y(S.image[xt],!0,s.maxCubemapSize):nt[xt]=U?S.image[xt].image:S.image[xt],nt[xt]=$(S,nt[xt]);let N=nt[0],Z=r.convert(S.format,S.colorSpace),K=r.convert(S.type),lt=C(S.internalFormat,Z,K,S.normalized,S.colorSpace),ft=S.isVideoTexture!==!0,Nt=ct.__version===void 0||ot===!0,at=et.dataReady,At=b(S,N);jt(i.TEXTURE_CUBE_MAP,S);let kt;if(S.isDepthTexture){if(lt=v(S.format===ri,S.type),Nt)if(ft)e.texStorage2D(i.TEXTURE_CUBE_MAP,1,lt,N.width,N.height);else for(let xt=0;xt<6;xt++)e.texImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,0,lt,N.width,N.height,0,Z,K,null)}else if(ut){ft&&Nt&&e.texStorage2D(i.TEXTURE_CUBE_MAP,At,lt,N.width,N.height);for(let xt=0;xt<6;xt++){kt=nt[xt].mipmaps;for(let ae=0;ae<kt.length;ae++){let Ue=kt[ae];S.format!==Nn?Z!==null?ft?at&&e.compressedTexSubImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,ae,0,0,Ue.width,Ue.height,Z,Ue.data):e.compressedTexImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,ae,lt,Ue.width,Ue.height,0,Ue.data):Ut("WebGLRenderer: Attempt to load unsupported compressed texture format in .setTextureCube()"):ft?at&&e.texSubImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,ae,0,0,Ue.width,Ue.height,Z,K,Ue.data):e.texImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,ae,lt,Ue.width,Ue.height,0,Z,K,Ue.data)}}}else{if(kt=S.mipmaps,ft&&Nt){kt.length>0&&At++;let xt=rt(nt[0]);e.texStorage2D(i.TEXTURE_CUBE_MAP,At,lt,xt.width,xt.height)}for(let xt=0;xt<6;xt++)if(U){ft?at&&e.texSubImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,0,0,0,nt[xt].width,nt[xt].height,Z,K,nt[xt].data):e.texImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,0,lt,nt[xt].width,nt[xt].height,0,Z,K,nt[xt].data);for(let ae=0;ae<kt.length;ae++){let hi=kt[ae].image[xt].image;ft?at&&e.texSubImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,ae+1,0,0,hi.width,hi.height,Z,K,hi.data):e.texImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,ae+1,lt,hi.width,hi.height,0,Z,K,hi.data)}}else{ft?at&&e.texSubImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,0,0,0,Z,K,nt[xt]):e.texImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,0,lt,Z,K,nt[xt]);for(let ae=0;ae<kt.length;ae++){let Ue=kt[ae];ft?at&&e.texSubImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,ae+1,0,0,Z,K,Ue.image[xt]):e.texImage2D(i.TEXTURE_CUBE_MAP_POSITIVE_X+xt,ae+1,lt,Z,K,Ue.image[xt])}}}w(S)&&S.mipmapsAutoUpdate===!0&&M(i.TEXTURE_CUBE_MAP),ct.__version=et.version,S.onUpdate&&S.onUpdate(S)}R.__version=S.version}function le(R,S,z,ot,et,ct){let ht=r.convert(z.format,z.colorSpace),J=r.convert(z.type),j=C(z.internalFormat,ht,J,z.normalized,z.colorSpace),ut=n.get(S),U=n.get(z);if(U.__renderTarget=S,!ut.__hasExternalTextures){let nt=Math.max(1,S.width>>ct),N=Math.max(1,S.height>>ct);et===i.TEXTURE_3D||et===i.TEXTURE_2D_ARRAY?e.texImage3D(et,ct,j,nt,N,S.depth,0,ht,J,null):e.texImage2D(et,ct,j,nt,N,0,ht,J,null)}e.bindFramebuffer(i.FRAMEBUFFER,R),pt(S)?o.framebufferTexture2DMultisampleEXT(i.FRAMEBUFFER,ot,et,U.__webglTexture,0,ie(S)):(et===i.TEXTURE_2D||et>=i.TEXTURE_CUBE_MAP_POSITIVE_X&&et<=i.TEXTURE_CUBE_MAP_NEGATIVE_Z)&&i.framebufferTexture2D(i.FRAMEBUFFER,ot,et,U.__webglTexture,ct),e.bindFramebuffer(i.FRAMEBUFFER,null)}function Re(R,S,z){if(i.bindRenderbuffer(i.RENDERBUFFER,R),S.depthBuffer){let ot=S.depthTexture,et=ot&&ot.isDepthTexture?ot.type:null,ct=v(S.stencilBuffer,et),ht=S.stencilBuffer?i.DEPTH_STENCIL_ATTACHMENT:i.DEPTH_ATTACHMENT;pt(S)?o.renderbufferStorageMultisampleEXT(i.RENDERBUFFER,ie(S),ct,S.width,S.height):z?i.renderbufferStorageMultisample(i.RENDERBUFFER,ie(S),ct,S.width,S.height):i.renderbufferStorage(i.RENDERBUFFER,ct,S.width,S.height),i.framebufferRenderbuffer(i.FRAMEBUFFER,ht,i.RENDERBUFFER,R)}else{let ot=S.textures;for(let et=0;et<ot.length;et++){let ct=ot[et],ht=r.convert(ct.format,ct.colorSpace),J=r.convert(ct.type),j=C(ct.internalFormat,ht,J,ct.normalized,ct.colorSpace);pt(S)?o.renderbufferStorageMultisampleEXT(i.RENDERBUFFER,ie(S),j,S.width,S.height):z?i.renderbufferStorageMultisample(i.RENDERBUFFER,ie(S),j,S.width,S.height):i.renderbufferStorage(i.RENDERBUFFER,j,S.width,S.height)}}i.bindRenderbuffer(i.RENDERBUFFER,null)}function ve(R,S,z){let ot=S.isWebGLCubeRenderTarget===!0;if(e.bindFramebuffer(i.FRAMEBUFFER,R),!(S.depthTexture&&S.depthTexture.isDepthTexture))throw new Error("THREE.WebGLTextures: renderTarget.depthTexture must be an instance of THREE.DepthTexture.");let et=n.get(S.depthTexture);et.__renderTarget=S;let ct=ot?S.depthTexture.image[0]:S.depthTexture.image;(!et.__webglTexture||ct.width!==S.width||ct.height!==S.height)&&(ct.width=S.width,ct.height=S.height,S.depthTexture.needsUpdate=!0),ot?gt(S.depthTexture,0):dt(S.depthTexture,0);let ht=et.__webglTexture,J=ie(S),j=ot?i.TEXTURE_CUBE_MAP_POSITIVE_X+z:i.TEXTURE_2D,ut=S.depthTexture.format===ri?i.DEPTH_STENCIL_ATTACHMENT:i.DEPTH_ATTACHMENT;if(S.depthTexture.format===ei)pt(S)?o.framebufferTexture2DMultisampleEXT(i.FRAMEBUFFER,ut,j,ht,0,J):i.framebufferTexture2D(i.FRAMEBUFFER,ut,j,ht,0);else if(S.depthTexture.format===ri)pt(S)?o.framebufferTexture2DMultisampleEXT(i.FRAMEBUFFER,ut,j,ht,0,J):i.framebufferTexture2D(i.FRAMEBUFFER,ut,j,ht,0);else throw new Error("THREE.WebGLTextures: Unknown depthTexture format.")}function Me(R){let S=n.get(R),z=R.isWebGLCubeRenderTarget===!0;if(S.__boundDepthTexture!==R.depthTexture){let ot=R.depthTexture;if(S.__depthDisposeCallback&&S.__depthDisposeCallback(),ot){let et=()=>{delete S.__boundDepthTexture,delete S.__depthDisposeCallback,ot.removeEventListener("dispose",et)};ot.addEventListener("dispose",et),S.__depthDisposeCallback=et}S.__boundDepthTexture=ot}if(R.depthTexture&&!S.__autoAllocateDepthBuffer)if(z)for(let ot=0;ot<6;ot++)ve(S.__webglFramebuffer[ot],R,ot);else R.texture.mipmaps.length>0?ve(S.__webglFramebuffer[0],R,0):ve(S.__webglFramebuffer,R,0);else if(z){S.__webglDepthbuffer=[];for(let ot=0;ot<6;ot++)if(e.bindFramebuffer(i.FRAMEBUFFER,S.__webglFramebuffer[ot]),S.__webglDepthbuffer[ot]===void 0)S.__webglDepthbuffer[ot]=i.createRenderbuffer(),Re(S.__webglDepthbuffer[ot],R,!1);else{let et=R.stencilBuffer?i.DEPTH_STENCIL_ATTACHMENT:i.DEPTH_ATTACHMENT,ct=S.__webglDepthbuffer[ot];i.bindRenderbuffer(i.RENDERBUFFER,ct),i.framebufferRenderbuffer(i.FRAMEBUFFER,et,i.RENDERBUFFER,ct)}}else if(R.texture.mipmaps.length>0?e.bindFramebuffer(i.FRAMEBUFFER,S.__webglFramebuffer[0]):e.bindFramebuffer(i.FRAMEBUFFER,S.__webglFramebuffer),S.__webglDepthbuffer===void 0)S.__webglDepthbuffer=i.createRenderbuffer(),Re(S.__webglDepthbuffer,R,!1);else{let et=R.stencilBuffer?i.DEPTH_STENCIL_ATTACHMENT:i.DEPTH_ATTACHMENT,ct=S.__webglDepthbuffer;i.bindRenderbuffer(i.RENDERBUFFER,ct),i.framebufferRenderbuffer(i.FRAMEBUFFER,et,i.RENDERBUFFER,ct)}e.bindFramebuffer(i.FRAMEBUFFER,null)}function we(R,S,z){let ot=n.get(R);S!==void 0&&le(ot.__webglFramebuffer,R,R.texture,i.COLOR_ATTACHMENT0,i.TEXTURE_2D,0),z!==void 0&&Me(R)}function Ee(R){let S=R.texture,z=n.get(R),ot=n.get(S);R.addEventListener("dispose",I),D(R);let et=R.textures,ct=R.isWebGLCubeRenderTarget===!0,ht=et.length>1;if(ht||(ot.__webglTexture===void 0&&(ot.__webglTexture=i.createTexture()),ot.__version=S.version,a.memory.textures++),ct){z.__webglFramebuffer=[];for(let J=0;J<6;J++)if(S.mipmaps.length>0){z.__webglFramebuffer[J]=[];for(let j=0;j<S.mipmaps.length;j++)z.__webglFramebuffer[J][j]=i.createFramebuffer()}else z.__webglFramebuffer[J]=i.createFramebuffer()}else{if(S.mipmaps.length>0){z.__webglFramebuffer=[];for(let J=0;J<S.mipmaps.length;J++)z.__webglFramebuffer[J]=i.createFramebuffer()}else z.__webglFramebuffer=i.createFramebuffer();if(ht)for(let J=0,j=et.length;J<j;J++){let ut=n.get(et[J]);ut.__webglTexture===void 0&&(ut.__webglTexture=i.createTexture(),a.memory.textures++)}if(R.samples>0&&pt(R)===!1){z.__webglMultisampledFramebuffer=i.createFramebuffer(),z.__webglColorRenderbuffer=[],e.bindFramebuffer(i.FRAMEBUFFER,z.__webglMultisampledFramebuffer);for(let J=0;J<et.length;J++){let j=et[J];z.__webglColorRenderbuffer[J]=i.createRenderbuffer(),i.bindRenderbuffer(i.RENDERBUFFER,z.__webglColorRenderbuffer[J]);let ut=r.convert(j.format,j.colorSpace),U=r.convert(j.type),nt=C(j.internalFormat,ut,U,j.normalized,j.colorSpace,R.isXRRenderTarget===!0),N=ie(R);i.renderbufferStorageMultisample(i.RENDERBUFFER,N,nt,R.width,R.height),i.framebufferRenderbuffer(i.FRAMEBUFFER,i.COLOR_ATTACHMENT0+J,i.RENDERBUFFER,z.__webglColorRenderbuffer[J])}i.bindRenderbuffer(i.RENDERBUFFER,null),R.depthBuffer&&(z.__webglDepthRenderbuffer=i.createRenderbuffer(),Re(z.__webglDepthRenderbuffer,R,!0)),e.bindFramebuffer(i.FRAMEBUFFER,null)}}if(ct){e.bindTexture(i.TEXTURE_CUBE_MAP,ot.__webglTexture),jt(i.TEXTURE_CUBE_MAP,S);for(let J=0;J<6;J++)if(S.mipmaps.length>0)for(let j=0;j<S.mipmaps.length;j++)le(z.__webglFramebuffer[J][j],R,S,i.COLOR_ATTACHMENT0,i.TEXTURE_CUBE_MAP_POSITIVE_X+J,j);else le(z.__webglFramebuffer[J],R,S,i.COLOR_ATTACHMENT0,i.TEXTURE_CUBE_MAP_POSITIVE_X+J,0);w(S)?M(i.TEXTURE_CUBE_MAP):S.mipmaps.length>0&&i.texParameteri(i.TEXTURE_CUBE_MAP,i.TEXTURE_MAX_LEVEL,S.mipmaps.length-1),e.unbindTexture()}else if(ht){for(let J=0,j=et.length;J<j;J++){let ut=et[J],U=n.get(ut),nt=i.TEXTURE_2D;(R.isWebGL3DRenderTarget||R.isWebGLArrayRenderTarget)&&(nt=R.isWebGL3DRenderTarget?i.TEXTURE_3D:i.TEXTURE_2D_ARRAY),e.bindTexture(nt,U.__webglTexture),jt(nt,ut),le(z.__webglFramebuffer,R,ut,i.COLOR_ATTACHMENT0+J,nt,0),w(ut)&&M(nt)}e.unbindTexture()}else{let J=i.TEXTURE_2D;if((R.isWebGL3DRenderTarget||R.isWebGLArrayRenderTarget)&&(J=R.isWebGL3DRenderTarget?i.TEXTURE_3D:i.TEXTURE_2D_ARRAY),e.bindTexture(J,ot.__webglTexture),jt(J,S),S.mipmaps.length>0)for(let j=0;j<S.mipmaps.length;j++)le(z.__webglFramebuffer[j],R,S,i.COLOR_ATTACHMENT0,J,j);else le(z.__webglFramebuffer,R,S,i.COLOR_ATTACHMENT0,J,0);w(S)?M(J):S.mipmaps.length>0&&i.texParameteri(J,i.TEXTURE_MAX_LEVEL,S.mipmaps.length-1),e.unbindTexture()}R.depthBuffer&&Me(R)}function k(R){let S=R.textures;for(let z=0,ot=S.length;z<ot;z++){let et=S[z];if(w(et)&&et.mipmapsAutoUpdate===!0){let ct=A(R),ht=n.get(et).__webglTexture;e.bindTexture(ct,ht),M(ct),e.unbindTexture()}}}let pe=[];function Xt(R){if(R.samples>0){if(pt(R)===!1){let S=R.textures,z=R.width,ot=R.height,et=i.COLOR_BUFFER_BIT,ct=R.stencilBuffer?i.DEPTH_STENCIL_ATTACHMENT:i.DEPTH_ATTACHMENT,ht=n.get(R),J=S.length>1;if(J)for(let ut=0;ut<S.length;ut++)e.bindFramebuffer(i.FRAMEBUFFER,ht.__webglMultisampledFramebuffer),i.framebufferRenderbuffer(i.FRAMEBUFFER,i.COLOR_ATTACHMENT0+ut,i.RENDERBUFFER,null),e.bindFramebuffer(i.FRAMEBUFFER,ht.__webglFramebuffer),i.framebufferTexture2D(i.DRAW_FRAMEBUFFER,i.COLOR_ATTACHMENT0+ut,i.TEXTURE_2D,null,0);e.bindFramebuffer(i.READ_FRAMEBUFFER,ht.__webglMultisampledFramebuffer),R.texture.mipmaps.length>0?e.bindFramebuffer(i.DRAW_FRAMEBUFFER,ht.__webglFramebuffer[0]):e.bindFramebuffer(i.DRAW_FRAMEBUFFER,ht.__webglFramebuffer);for(let ut=0;ut<S.length;ut++){if(R.resolveDepthBuffer&&(R.depthBuffer&&(et|=i.DEPTH_BUFFER_BIT),R.stencilBuffer&&R.resolveStencilBuffer&&(et|=i.STENCIL_BUFFER_BIT)),J){i.framebufferRenderbuffer(i.READ_FRAMEBUFFER,i.COLOR_ATTACHMENT0,i.RENDERBUFFER,ht.__webglColorRenderbuffer[ut]);let U=n.get(S[ut]).__webglTexture;i.framebufferTexture2D(i.DRAW_FRAMEBUFFER,i.COLOR_ATTACHMENT0,i.TEXTURE_2D,U,0)}i.blitFramebuffer(0,0,z,ot,0,0,z,ot,et,i.NEAREST),l===!0&&(pe.length=0,pe.push(i.COLOR_ATTACHMENT0+ut),R.depthBuffer&&R.storeMultisampledDepthBuffer===!1&&pe.push(ct),i.invalidateFramebuffer(i.READ_FRAMEBUFFER,pe))}if(e.bindFramebuffer(i.READ_FRAMEBUFFER,null),e.bindFramebuffer(i.DRAW_FRAMEBUFFER,null),J)for(let ut=0;ut<S.length;ut++){e.bindFramebuffer(i.FRAMEBUFFER,ht.__webglMultisampledFramebuffer),i.framebufferRenderbuffer(i.FRAMEBUFFER,i.COLOR_ATTACHMENT0+ut,i.RENDERBUFFER,ht.__webglColorRenderbuffer[ut]);let U=n.get(S[ut]).__webglTexture;e.bindFramebuffer(i.FRAMEBUFFER,ht.__webglFramebuffer),i.framebufferTexture2D(i.DRAW_FRAMEBUFFER,i.COLOR_ATTACHMENT0+ut,i.TEXTURE_2D,U,0)}e.bindFramebuffer(i.DRAW_FRAMEBUFFER,ht.__webglMultisampledFramebuffer)}else if(R.depthBuffer&&R.storeMultisampledDepthBuffer===!1&&l){let S=R.stencilBuffer?i.DEPTH_STENCIL_ATTACHMENT:i.DEPTH_ATTACHMENT;i.invalidateFramebuffer(i.DRAW_FRAMEBUFFER,[S])}}}function ie(R){return Math.min(s.maxSamples,R.samples)}function pt(R){let S=n.get(R);return R.samples>0&&t.has("WEBGL_multisampled_render_to_texture")===!0&&S.__useRenderToTexture!==!1}function me(R){let S=a.render.frame;h.get(R)!==S&&(h.set(R,S),R.update())}function $(R,S){let z=R.colorSpace,ot=R.format,et=R.type;return R.isCompressedTexture===!0||R.isVideoTexture===!0||z!==zi&&z!==ai&&(Zt.getTransfer(z)===se?(ot!==Nn||et!==on)&&Ut("WebGLTextures: sRGB encoded textures have to use RGBAFormat and UnsignedByteType."):zt("WebGLTextures: Unsupported texture color space:",z)),S}function rt(R){return typeof HTMLImageElement<"u"&&R instanceof HTMLImageElement?(c.width=R.naturalWidth||R.width,c.height=R.naturalHeight||R.height):typeof VideoFrame<"u"&&R instanceof VideoFrame?(c.width=R.displayWidth,c.height=R.displayHeight):(c.width=R.width,c.height=R.height),c}this.allocateTextureUnit=Ot,this.resetTextureUnits=Q,this.getTextureUnits=it,this.setTextureUnits=St,this.setTexture2D=dt,this.setTexture2DArray=Mt,this.setTexture3D=Pt,this.setTextureCube=gt,this.rebindTextures=we,this.setupRenderTarget=Ee,this.updateRenderTargetMipmap=k,this.updateMultisampleRenderTarget=Xt,this.setupDepthRenderbuffer=Me,this.setupFrameBufferTexture=le,this.useMultisampledRTT=pt,this.dispose=V}function yx(i,t){function e(n,s=ai){let r,a=Zt.getTransfer(s);if(n===on)return i.UNSIGNED_BYTE;if(n===oo)return i.UNSIGNED_SHORT_4_4_4_4;if(n===lo)return i.UNSIGNED_SHORT_5_5_5_1;if(n===uc)return i.UNSIGNED_INT_5_9_9_9_REV;if(n===dc)return i.UNSIGNED_INT_10F_11F_11F_REV;if(n===cc)return i.BYTE;if(n===hc)return i.SHORT;if(n===Ls)return i.UNSIGNED_SHORT;if(n===ao)return i.INT;if(n===Ln)return i.UNSIGNED_INT;if(n===yn)return i.FLOAT;if(n===Dn)return i.HALF_FLOAT;if(n===fc)return i.ALPHA;if(n===pc)return i.RGB;if(n===Nn)return i.RGBA;if(n===ei)return i.DEPTH_COMPONENT;if(n===ri)return i.DEPTH_STENCIL;if(n===co)return i.RED;if(n===ho)return i.RED_INTEGER;if(n===Ai)return i.RG;if(n===uo)return i.RG_INTEGER;if(n===fo)return i.RGBA_INTEGER;if(n===Pr||n===Ir||n===Lr||n===Dr)if(a===se)if(r=t.get("WEBGL_compressed_texture_s3tc_srgb"),r!==null){if(n===Pr)return r.COMPRESSED_SRGB_S3TC_DXT1_EXT;if(n===Ir)return r.COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT;if(n===Lr)return r.COMPRESSED_SRGB_ALPHA_S3TC_DXT3_EXT;if(n===Dr)return r.COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT}else return null;else if(r=t.get("WEBGL_compressed_texture_s3tc"),r!==null){if(n===Pr)return r.COMPRESSED_RGB_S3TC_DXT1_EXT;if(n===Ir)return r.COMPRESSED_RGBA_S3TC_DXT1_EXT;if(n===Lr)return r.COMPRESSED_RGBA_S3TC_DXT3_EXT;if(n===Dr)return r.COMPRESSED_RGBA_S3TC_DXT5_EXT}else return null;if(n===po||n===mo||n===go||n===_o)if(r=t.get("WEBGL_compressed_texture_pvrtc"),r!==null){if(n===po)return r.COMPRESSED_RGB_PVRTC_4BPPV1_IMG;if(n===mo)return r.COMPRESSED_RGB_PVRTC_2BPPV1_IMG;if(n===go)return r.COMPRESSED_RGBA_PVRTC_4BPPV1_IMG;if(n===_o)return r.COMPRESSED_RGBA_PVRTC_2BPPV1_IMG}else return null;if(n===xo||n===vo||n===yo||n===bo||n===So||n===Nr||n===Mo)if(r=t.get("WEBGL_compressed_texture_etc"),r!==null){if(n===xo||n===vo)return a===se?r.COMPRESSED_SRGB8_ETC2:r.COMPRESSED_RGB8_ETC2;if(n===yo)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ETC2_EAC:r.COMPRESSED_RGBA8_ETC2_EAC;if(n===bo)return r.COMPRESSED_R11_EAC;if(n===So)return r.COMPRESSED_SIGNED_R11_EAC;if(n===Nr)return r.COMPRESSED_RG11_EAC;if(n===Mo)return r.COMPRESSED_SIGNED_RG11_EAC}else return null;if(n===wo||n===Eo||n===Ao||n===To||n===Co||n===Ro||n===Po||n===Io||n===Lo||n===Do||n===No||n===Uo||n===Fo||n===Oo)if(r=t.get("WEBGL_compressed_texture_astc"),r!==null){if(n===wo)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_4x4_KHR:r.COMPRESSED_RGBA_ASTC_4x4_KHR;if(n===Eo)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_5x4_KHR:r.COMPRESSED_RGBA_ASTC_5x4_KHR;if(n===Ao)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_5x5_KHR:r.COMPRESSED_RGBA_ASTC_5x5_KHR;if(n===To)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_6x5_KHR:r.COMPRESSED_RGBA_ASTC_6x5_KHR;if(n===Co)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_6x6_KHR:r.COMPRESSED_RGBA_ASTC_6x6_KHR;if(n===Ro)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_8x5_KHR:r.COMPRESSED_RGBA_ASTC_8x5_KHR;if(n===Po)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_8x6_KHR:r.COMPRESSED_RGBA_ASTC_8x6_KHR;if(n===Io)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_8x8_KHR:r.COMPRESSED_RGBA_ASTC_8x8_KHR;if(n===Lo)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_10x5_KHR:r.COMPRESSED_RGBA_ASTC_10x5_KHR;if(n===Do)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_10x6_KHR:r.COMPRESSED_RGBA_ASTC_10x6_KHR;if(n===No)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_10x8_KHR:r.COMPRESSED_RGBA_ASTC_10x8_KHR;if(n===Uo)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_10x10_KHR:r.COMPRESSED_RGBA_ASTC_10x10_KHR;if(n===Fo)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_12x10_KHR:r.COMPRESSED_RGBA_ASTC_12x10_KHR;if(n===Oo)return a===se?r.COMPRESSED_SRGB8_ALPHA8_ASTC_12x12_KHR:r.COMPRESSED_RGBA_ASTC_12x12_KHR}else return null;if(n===Bo||n===ko||n===zo)if(r=t.get("EXT_texture_compression_bptc"),r!==null){if(n===Bo)return a===se?r.COMPRESSED_SRGB_ALPHA_BPTC_UNORM_EXT:r.COMPRESSED_RGBA_BPTC_UNORM_EXT;if(n===ko)return r.COMPRESSED_RGB_BPTC_SIGNED_FLOAT_EXT;if(n===zo)return r.COMPRESSED_RGB_BPTC_UNSIGNED_FLOAT_EXT}else return null;if(n===Vo||n===Ho||n===Ur||n===Go)if(r=t.get("EXT_texture_compression_rgtc"),r!==null){if(n===Vo)return r.COMPRESSED_RED_RGTC1_EXT;if(n===Ho)return r.COMPRESSED_SIGNED_RED_RGTC1_EXT;if(n===Ur)return r.COMPRESSED_RED_GREEN_RGTC2_EXT;if(n===Go)return r.COMPRESSED_SIGNED_RED_GREEN_RGTC2_EXT}else return null;return n===Xi?i.UNSIGNED_INT_24_8:i[n]!==void 0?i[n]:null}return{convert:e}}var bx=`
void main() {

	gl_Position = vec4( position, 1.0 );

}`,Sx=`
uniform sampler2DArray depthColor;
uniform float depthWidth;
uniform float depthHeight;

void main() {

	vec2 coord = vec2( gl_FragCoord.x / depthWidth, gl_FragCoord.y / depthHeight );

	if ( coord.x >= 1.0 ) {

		gl_FragDepth = texture( depthColor, vec3( coord.x - 1.0, coord.y, 1 ) ).r;

	} else {

		gl_FragDepth = texture( depthColor, vec3( coord.x, coord.y, 0 ) ).r;

	}

}`,Fc=class{constructor(){this.texture=null,this.mesh=null,this.depthNear=0,this.depthFar=0}init(t,e){if(this.texture===null){let n=new dr(t.texture);(t.depthNear!==e.depthNear||t.depthFar!==e.depthFar)&&(this.depthNear=t.depthNear,this.depthFar=t.depthFar),this.texture=n}}getMesh(t){if(this.texture!==null&&this.mesh===null){let e=t.cameras[0].viewport,n=new vn({vertexShader:bx,fragmentShader:Sx,uniforms:{depthColor:{value:this.texture},depthWidth:{value:e.z},depthHeight:{value:e.w}}});this.mesh=new xe(new fr(20,20),n)}return this.mesh}reset(){this.texture=null,this.mesh=null}getDepthTexture(){return this.texture}},Oc=class extends Rn{constructor(t,e){super();let n=this,s=null,r=1,a=null,o="local-floor",l=1,c=null,h=null,d=null,u=null,m=null,p=null,x=typeof XRWebGLBinding<"u",f=new Fc,_={},y=e.getContextAttributes(),w=null,M=null,A=[],C=[],v=new Ft,b=null,D=null,E=new Je;E.viewport=new re;let P=new Je;P.viewport=new re;let I=[E,P],F=new eo,L=null,V=null;this.cameraAutoUpdate=!0,this.enabled=!1,this.isPresenting=!1,this.getController=function(tt){let dt=A[tt];return dt===void 0&&(dt=new Ms,A[tt]=dt),dt.getTargetRaySpace()},this.getControllerGrip=function(tt){let dt=A[tt];return dt===void 0&&(dt=new Ms,A[tt]=dt),dt.getGripSpace()},this.getHand=function(tt){let dt=A[tt];return dt===void 0&&(dt=new Ms,A[tt]=dt),dt.getHandSpace()};function G(tt){let dt=C.indexOf(tt.inputSource);if(dt===-1)return;let Mt=A[dt];Mt!==void 0&&(Mt.update(tt.inputSource,tt.frame,c||a),Mt.dispatchEvent({type:tt.type,data:tt.inputSource}))}function H(){s.removeEventListener("select",G),s.removeEventListener("selectstart",G),s.removeEventListener("selectend",G),s.removeEventListener("squeeze",G),s.removeEventListener("squeezestart",G),s.removeEventListener("squeezeend",G),s.removeEventListener("end",H),s.removeEventListener("inputsourceschange",st);for(let tt=0;tt<A.length;tt++){let dt=C[tt];dt!==null&&(C[tt]=null,A[tt].disconnect(dt))}L=null,V=null,f.reset();for(let tt in _)delete _[tt];if(t.setRenderTarget(w),m=null,u=null,d=null,s=null,M=null,Ot.stop(),n.isPresenting=!1,t.setPixelRatio(b),t.setSize(v.width,v.height,!1),D!==null){let tt=D.camera;tt.fov=D.fov,tt.zoom=D.zoom,tt.updateProjectionMatrix(),D=null}n.dispatchEvent({type:"sessionend"})}this.setFramebufferScaleFactor=function(tt){r=tt,n.isPresenting===!0&&Ut("WebXRManager: Cannot change framebuffer scale while presenting.")},this.setReferenceSpaceType=function(tt){o=tt,n.isPresenting===!0&&Ut("WebXRManager: Cannot change reference space type while presenting.")},this.getReferenceSpace=function(){return c||a},this.setReferenceSpace=function(tt){c=tt},this.getBaseLayer=function(){return u!==null?u:m},this.getBinding=function(){return d===null&&x&&(d=new XRWebGLBinding(s,e)),d},this.getFrame=function(){return p},this.getSession=function(){return s},this.setSession=async function(tt){if(s=tt,s!==null){if(w=t.getRenderTarget(),s.addEventListener("select",G),s.addEventListener("selectstart",G),s.addEventListener("selectend",G),s.addEventListener("squeeze",G),s.addEventListener("squeezestart",G),s.addEventListener("squeezeend",G),s.addEventListener("end",H),s.addEventListener("inputsourceschange",st),y.xrCompatible!==!0&&await e.makeXRCompatible(),b=t.getPixelRatio(),t.getSize(v),x&&"createProjectionLayer"in XRWebGLBinding.prototype){let Mt=null,Pt=null,gt=null;y.depth&&(gt=y.stencil?e.DEPTH24_STENCIL8:e.DEPTH_COMPONENT24,Mt=y.stencil?ri:ei,Pt=y.stencil?Xi:Ln);let Bt={colorFormat:e.RGBA8,depthFormat:gt,scaleFactor:r};d=this.getBinding(),u=d.createProjectionLayer(Bt),s.updateRenderState({layers:[u]}),t.setPixelRatio(1),t.setSize(u.textureWidth,u.textureHeight,!1),M=new dn(u.textureWidth,u.textureHeight,{format:Nn,type:on,depthTexture:new ii(u.textureWidth,u.textureHeight,Pt,void 0,void 0,void 0,void 0,void 0,void 0,Mt),stencilBuffer:y.stencil,colorSpace:t.outputColorSpace,samples:y.antialias?4:0,resolveDepthBuffer:u.ignoreDepthValues===!1,resolveStencilBuffer:u.ignoreDepthValues===!1,storeMultisampledDepthBuffer:u.ignoreDepthValues===!1,storeMultisampledStencilBuffer:u.ignoreDepthValues===!1})}else{let Mt={antialias:y.antialias,alpha:!0,depth:y.depth,stencil:y.stencil,framebufferScaleFactor:r};m=new XRWebGLLayer(s,e,Mt),s.updateRenderState({baseLayer:m}),t.setPixelRatio(1),t.setSize(m.framebufferWidth,m.framebufferHeight,!1),M=new dn(m.framebufferWidth,m.framebufferHeight,{format:Nn,type:on,colorSpace:t.outputColorSpace,stencilBuffer:y.stencil,resolveDepthBuffer:m.ignoreDepthValues===!1,resolveStencilBuffer:m.ignoreDepthValues===!1,storeMultisampledDepthBuffer:m.ignoreDepthValues===!1,storeMultisampledStencilBuffer:m.ignoreDepthValues===!1})}M.isXRRenderTarget=!0,this.setFoveation(l),c=null,a=await s.requestReferenceSpace(o),Ot.setContext(s),Ot.start(),n.isPresenting=!0,n.dispatchEvent({type:"sessionstart"})}},this.getEnvironmentBlendMode=function(){if(s!==null)return s.environmentBlendMode},this.getDepthTexture=function(){return f.getDepthTexture()};function st(tt){for(let dt=0;dt<tt.removed.length;dt++){let Mt=tt.removed[dt],Pt=C.indexOf(Mt);Pt>=0&&(C[Pt]=null,A[Pt].disconnect(Mt))}for(let dt=0;dt<tt.added.length;dt++){let Mt=tt.added[dt],Pt=C.indexOf(Mt);if(Pt===-1){for(let Bt=0;Bt<A.length;Bt++)if(Bt>=C.length){C.push(Mt),Pt=Bt;break}else if(C[Bt]===null){C[Bt]=Mt,Pt=Bt;break}if(Pt===-1)break}let gt=A[Pt];gt&&gt.connect(Mt)}}function q(tt,dt){dt===null?tt.matrixWorld.copy(tt.matrix):tt.matrixWorld.multiplyMatrices(dt.matrixWorld,tt.matrix),tt.matrixWorldInverse.copy(tt.matrixWorld).invert()}this.updateCamera=function(tt){if(s===null)return;let dt=tt.near,Mt=tt.far;f.texture!==null&&(f.depthNear>0&&(dt=f.depthNear),f.depthFar>0&&(Mt=f.depthFar)),F.near=P.near=E.near=dt,F.far=P.far=E.far=Mt,(L!==F.near||V!==F.far)&&(s.updateRenderState({depthNear:F.near,depthFar:F.far}),L=F.near,V=F.far),F.layers.mask=tt.layers.mask|6,E.layers.mask=F.layers.mask&-5,P.layers.mask=F.layers.mask&-3;let Pt=tt.parent,gt=F.cameras;q(F,Pt);for(let Bt=0;Bt<gt.length;Bt++)q(gt[Bt],Pt);F.projectionMatrix.copy(E.projectionMatrix),F.projectionMatrixInverse.copy(E.projectionMatrixInverse),D===null&&tt.isPerspectiveCamera&&(D={camera:tt,fov:tt.fov,zoom:tt.zoom}),Q(tt,F,Pt)};function Q(tt,dt,Mt){Mt===null?tt.matrix.copy(dt.matrixWorld):(tt.matrix.copy(Mt.matrixWorld),tt.matrix.invert(),tt.matrix.multiply(dt.matrixWorld)),tt.matrix.decompose(tt.position,tt.quaternion,tt.scale),tt.updateMatrixWorld(!0),tt.projectionMatrix.copy(dt.projectionMatrix),tt.projectionMatrixInverse.copy(dt.projectionMatrixInverse),tt.isPerspectiveCamera&&(tt.fov=ys*2*Math.atan(1/tt.projectionMatrix.elements[5]),tt.zoom=1)}this.getCamera=function(){return F},this.getFoveation=function(){if(!(u===null&&m===null))return l},this.setFoveation=function(tt){l=tt,u!==null&&(u.fixedFoveation=tt),m!==null&&m.fixedFoveation!==void 0&&(m.fixedFoveation=tt)},this.hasDepthSensing=function(){return f.texture!==null},this.getDepthSensingMesh=function(){return f.getMesh(F)},this.getCameraTexture=function(tt){return _[tt]};let it=null;function St(tt,dt){if(h=dt.getViewerPose(c||a),p=dt,h!==null){let Mt=h.views;m!==null&&(t.setRenderTargetFramebuffer(M,m.framebuffer),t.setRenderTarget(M));let Pt=!1;Mt.length!==F.cameras.length&&(F.cameras.length=0,Pt=!0);for(let It=0;It<Mt.length;It++){let jt=Mt[It],Kt=null;if(m!==null)Kt=m.getViewport(jt);else{let de=d.getViewSubImage(u,jt);Kt=de.viewport,It===0&&(t.setRenderTargetTextures(M,de.colorTexture,de.depthStencilTexture),t.setRenderTarget(M))}let Dt=I[It];Dt===void 0&&(Dt=new Je,Dt.layers.enable(It),Dt.viewport=new re,I[It]=Dt),Dt.matrix.fromArray(jt.transform.matrix),Dt.matrix.decompose(Dt.position,Dt.quaternion,Dt.scale),Dt.projectionMatrix.fromArray(jt.projectionMatrix),Dt.projectionMatrixInverse.copy(Dt.projectionMatrix).invert(),Dt.viewport.set(Kt.x,Kt.y,Kt.width,Kt.height),It===0&&(F.matrix.copy(Dt.matrix),F.matrix.decompose(F.position,F.quaternion,F.scale)),Pt===!0&&F.cameras.push(Dt)}let gt=s.enabledFeatures;if(gt&&gt.includes("depth-sensing")&&s.depthUsage=="gpu-optimized"&&x){d=n.getBinding();let It=d.getDepthInformation(Mt[0]);It&&It.isValid&&It.texture&&f.init(It,s.renderState)}if(gt&&gt.includes("camera-access")&&x){t.state.unbindTexture(),d=n.getBinding();for(let It=0;It<Mt.length;It++){let jt=Mt[It].camera;if(jt){let Kt=_[jt];Kt||(Kt=new dr,_[jt]=Kt);let Dt=d.getCameraImage(jt);Kt.sourceTexture=Dt}}}}for(let Mt=0;Mt<A.length;Mt++){let Pt=C[Mt],gt=A[Mt];Pt!==null&&gt!==void 0&&gt.update(Pt,dt,c||a)}it&&it(tt,dt),dt.detectedPlanes&&n.dispatchEvent({type:"planesdetected",data:dt}),p=null}let Ot=new dd;Ot.setAnimationLoop(St),this.setAnimationLoop=function(tt){it=tt},this.dispose=function(){}}},Mx=new Jt,Sd=new Vt;Sd.set(-1,0,0,0,1,0,0,0,1);function wx(i,t){function e(f,_){f.matrixAutoUpdate===!0&&f.updateMatrix(),_.value.copy(f.matrix)}function n(f,_){_.color.getRGB(f.fogColor.value,wc(i)),_.isFog?(f.fogNear.value=_.near,f.fogFar.value=_.far):_.isFogExp2&&(f.fogDensity.value=_.density)}function s(f,_,y,w,M){_.isNodeMaterial?_.uniformsNeedUpdate=!1:_.isMeshBasicMaterial?r(f,_):_.isMeshLambertMaterial?(r(f,_),_.envMap&&(f.envMapIntensity.value=_.envMapIntensity)):_.isMeshToonMaterial?(r(f,_),d(f,_)):_.isMeshPhongMaterial?(r(f,_),h(f,_),_.envMap&&(f.envMapIntensity.value=_.envMapIntensity)):_.isMeshStandardMaterial?(r(f,_),u(f,_),_.isMeshPhysicalMaterial&&m(f,_,M)):_.isMeshMatcapMaterial?(r(f,_),p(f,_)):_.isMeshDepthMaterial?r(f,_):_.isMeshDistanceMaterial?(r(f,_),x(f,_)):_.isMeshNormalMaterial?r(f,_):_.isLineBasicMaterial?(a(f,_),_.isLineDashedMaterial&&o(f,_)):_.isPointsMaterial?l(f,_,y,w):_.isSpriteMaterial?c(f,_):_.isShadowMaterial?(f.color.value.copy(_.color),f.opacity.value=_.opacity):_.isShaderMaterial&&(_.uniformsNeedUpdate=!1)}function r(f,_){f.opacity.value=_.opacity,_.color&&f.diffuse.value.copy(_.color),_.emissive&&f.emissive.value.copy(_.emissive).multiplyScalar(_.emissiveIntensity),_.map&&(f.map.value=_.map,e(_.map,f.mapTransform)),_.alphaMap&&(f.alphaMap.value=_.alphaMap,e(_.alphaMap,f.alphaMapTransform)),_.bumpMap&&(f.bumpMap.value=_.bumpMap,e(_.bumpMap,f.bumpMapTransform),f.bumpScale.value=_.bumpScale,_.side===Ve&&(f.bumpScale.value*=-1)),_.normalMap&&(f.normalMap.value=_.normalMap,e(_.normalMap,f.normalMapTransform),f.normalScale.value.copy(_.normalScale),_.side===Ve&&f.normalScale.value.negate()),_.displacementMap&&(f.displacementMap.value=_.displacementMap,e(_.displacementMap,f.displacementMapTransform),f.displacementScale.value=_.displacementScale,f.displacementBias.value=_.displacementBias),_.emissiveMap&&(f.emissiveMap.value=_.emissiveMap,e(_.emissiveMap,f.emissiveMapTransform)),_.specularMap&&(f.specularMap.value=_.specularMap,e(_.specularMap,f.specularMapTransform)),_.alphaTest>0&&(f.alphaTest.value=_.alphaTest);let y=t.get(_),w=y.envMap,M=y.envMapRotation;w&&(f.envMap.value=w,f.envMapRotation.value.setFromMatrix4(Mx.makeRotationFromEuler(M)).transpose(),w.isCubeTexture&&w.isRenderTargetTexture===!1&&f.envMapRotation.value.premultiply(Sd),f.reflectivity.value=_.reflectivity,f.ior.value=_.ior,f.refractionRatio.value=_.refractionRatio),_.lightMap&&(f.lightMap.value=_.lightMap,f.lightMapIntensity.value=_.lightMapIntensity,e(_.lightMap,f.lightMapTransform)),_.aoMap&&(f.aoMap.value=_.aoMap,f.aoMapIntensity.value=_.aoMapIntensity,e(_.aoMap,f.aoMapTransform))}function a(f,_){f.diffuse.value.copy(_.color),f.opacity.value=_.opacity,_.map&&(f.map.value=_.map,e(_.map,f.mapTransform))}function o(f,_){f.dashSize.value=_.dashSize,f.totalSize.value=_.dashSize+_.gapSize,f.scale.value=_.scale}function l(f,_,y,w){f.diffuse.value.copy(_.color),f.opacity.value=_.opacity,f.size.value=_.size*y,f.scale.value=w*.5,_.map&&(f.map.value=_.map,e(_.map,f.uvTransform)),_.alphaMap&&(f.alphaMap.value=_.alphaMap,e(_.alphaMap,f.alphaMapTransform)),_.alphaTest>0&&(f.alphaTest.value=_.alphaTest)}function c(f,_){f.diffuse.value.copy(_.color),f.opacity.value=_.opacity,f.rotation.value=_.rotation,_.map&&(f.map.value=_.map,e(_.map,f.mapTransform)),_.alphaMap&&(f.alphaMap.value=_.alphaMap,e(_.alphaMap,f.alphaMapTransform)),_.alphaTest>0&&(f.alphaTest.value=_.alphaTest)}function h(f,_){f.specular.value.copy(_.specular),f.shininess.value=Math.max(_.shininess,1e-4)}function d(f,_){_.gradientMap&&(f.gradientMap.value=_.gradientMap)}function u(f,_){f.metalness.value=_.metalness,_.metalnessMap&&(f.metalnessMap.value=_.metalnessMap,e(_.metalnessMap,f.metalnessMapTransform)),f.roughness.value=_.roughness,_.roughnessMap&&(f.roughnessMap.value=_.roughnessMap,e(_.roughnessMap,f.roughnessMapTransform)),_.envMap&&(f.envMapIntensity.value=_.envMapIntensity)}function m(f,_,y){f.ior.value=_.ior,_.diffuseRoughness>0&&(f.diffuseRoughness.value=_.diffuseRoughness,_.diffuseRoughnessMap&&(f.diffuseRoughnessMap.value=_.diffuseRoughnessMap,e(_.diffuseRoughnessMap,f.diffuseRoughnessMapTransform))),_.sheen>0&&(f.sheenColor.value.copy(_.sheenColor).multiplyScalar(_.sheen),f.sheenRoughness.value=_.sheenRoughness,_.sheenColorMap&&(f.sheenColorMap.value=_.sheenColorMap,e(_.sheenColorMap,f.sheenColorMapTransform)),_.sheenRoughnessMap&&(f.sheenRoughnessMap.value=_.sheenRoughnessMap,e(_.sheenRoughnessMap,f.sheenRoughnessMapTransform))),_.clearcoat>0&&(f.clearcoat.value=_.clearcoat,f.clearcoatRoughness.value=_.clearcoatRoughness,_.clearcoatMap&&(f.clearcoatMap.value=_.clearcoatMap,e(_.clearcoatMap,f.clearcoatMapTransform)),_.clearcoatRoughnessMap&&(f.clearcoatRoughnessMap.value=_.clearcoatRoughnessMap,e(_.clearcoatRoughnessMap,f.clearcoatRoughnessMapTransform)),_.clearcoatNormalMap&&(f.clearcoatNormalMap.value=_.clearcoatNormalMap,e(_.clearcoatNormalMap,f.clearcoatNormalMapTransform),f.clearcoatNormalScale.value.copy(_.clearcoatNormalScale),_.side===Ve&&f.clearcoatNormalScale.value.negate())),_.dispersion>0&&(f.dispersion.value=_.dispersion),_.retroreflectivity>0&&(f.retroreflectivity.value=_.retroreflectivity),_.iridescence>0&&(f.iridescence.value=_.iridescence,f.iridescenceIOR.value=_.iridescenceIOR,f.iridescenceThicknessMinimum.value=_.iridescenceThicknessMinimum,f.iridescenceThicknessMaximum.value=_.iridescenceThicknessMaximum,_.iridescenceMap&&(f.iridescenceMap.value=_.iridescenceMap,e(_.iridescenceMap,f.iridescenceMapTransform)),_.iridescenceThicknessMap&&(f.iridescenceThicknessMap.value=_.iridescenceThicknessMap,e(_.iridescenceThicknessMap,f.iridescenceThicknessMapTransform))),_.transmission>0&&(f.transmission.value=_.transmission,f.transmissionSamplerMap.value=y.texture,f.transmissionSamplerSize.value.set(y.width,y.height),_.transmissionMap&&(f.transmissionMap.value=_.transmissionMap,e(_.transmissionMap,f.transmissionMapTransform)),f.thickness.value=_.thickness,_.thicknessMap&&(f.thicknessMap.value=_.thicknessMap,e(_.thicknessMap,f.thicknessMapTransform)),f.attenuationDistance.value=_.attenuationDistance,f.attenuationColor.value.copy(_.attenuationColor)),_.anisotropy>0&&(f.anisotropyVector.value.set(_.anisotropy*Math.cos(_.anisotropyRotation),_.anisotropy*Math.sin(_.anisotropyRotation)),_.anisotropyMap&&(f.anisotropyMap.value=_.anisotropyMap,e(_.anisotropyMap,f.anisotropyMapTransform))),f.specularIntensity.value=_.specularIntensity,f.specularColor.value.copy(_.specularColor),_.specularColorMap&&(f.specularColorMap.value=_.specularColorMap,e(_.specularColorMap,f.specularColorMapTransform)),_.specularIntensityMap&&(f.specularIntensityMap.value=_.specularIntensityMap,e(_.specularIntensityMap,f.specularIntensityMapTransform))}function p(f,_){_.matcap&&(f.matcap.value=_.matcap)}function x(f,_){let y=t.get(_).light;f.referencePosition.value.setFromMatrixPosition(y.matrixWorld),f.nearDistance.value=y.shadow.camera.near,f.farDistance.value=y.shadow.camera.far}return{refreshFogUniforms:n,refreshMaterialUniforms:s}}function Ex(i,t,e,n){let s={},r={};function a(y,w){let M=w.program;n.uniformBlockBinding(y,M,s[y.id])}function o(y,w){let M=s[y.id];M===void 0&&(p(y),M=l(y),s[y.id]=M,y.addEventListener("dispose",f));let A=w.program;n.updateUBOMapping(y,A);let C=t.render.frame;r[y.id]!==C&&(c(y),r[y.id]=C)}function l(y){let w=i.createBuffer(),M=y.__size,A=y.usage;return i.bindBuffer(i.UNIFORM_BUFFER,w),i.bufferData(i.UNIFORM_BUFFER,M,A),i.bindBuffer(i.UNIFORM_BUFFER,null),w}function c(y){let w=s[y.id],M=y.uniforms,A=y.__cache;i.bindBuffer(i.UNIFORM_BUFFER,w);for(let C=0,v=M.length;C<v;C++){let b=M[C];if(Array.isArray(b))for(let D=0,E=b.length;D<E;D++)h(b[D],C,D,A);else h(b,C,0,A)}i.bindBuffer(i.UNIFORM_BUFFER,null)}function h(y,w,M,A){if(u(y,w,M,A)===!0){let C=y.__offset,v=y.value;if(Array.isArray(v)){let b=0;for(let D=0;D<v.length;D++){let E=v[D],P=x(E,!0);d(E,y.__data,b),b+=P.storage/Float32Array.BYTES_PER_ELEMENT}}else d(v,y.__data,0);i.bufferSubData(i.UNIFORM_BUFFER,C,y.__data)}}function d(y,w,M){typeof y=="number"||typeof y=="boolean"?w[M]=y:y.isMatrix3?(w[M]=y.elements[0],w[M+1]=y.elements[1],w[M+2]=y.elements[2],w[M+3]=0,w[M+4]=y.elements[3],w[M+5]=y.elements[4],w[M+6]=y.elements[5],w[M+7]=0,w[M+8]=y.elements[6],w[M+9]=y.elements[7],w[M+10]=y.elements[8],w[M+11]=0):ArrayBuffer.isView(y)?w.set(y.subarray(0,w.length-M),M):y.toArray(w,M)}function u(y,w,M,A){let C=y.value,v=w+"_"+M;if(Array.isArray(C)){A[v]===void 0&&(A[v]=[]);let b=A[v],D=!1;for(let E=0;E<C.length;E++)m(C[E],b,E)===!0&&(D=!0);return D}return m(C,A,v)}function m(y,w,M){if(w[M]===void 0)return typeof y=="number"||typeof y=="boolean"?w[M]=y:ArrayBuffer.isView(y)?w[M]=y.slice():w[M]=y.clone(),!0;{let A=w[M];if(typeof y=="number"||typeof y=="boolean"){if(A!==y)return w[M]=y,!0}else{if(ArrayBuffer.isView(y))return!0;if(A.equals(y)===!1)return A.copy(y),!0}}return!1}function p(y){let w=y.uniforms,M=0,A=16;for(let v=0,b=w.length;v<b;v++){let D=Array.isArray(w[v])?w[v]:[w[v]];for(let E=0,P=D.length;E<P;E++){let I=D[E],F=Array.isArray(I.value)?I.value:[I.value],L=Array.isArray(w[v])||Array.isArray(I.value),V=M;for(let H=0,st=F.length;H<st;H++){let q=F[H],Q=x(q,L),it=M%A,St=it%Q.boundary,Ot=it+St;M+=St,Ot!==0&&A-Ot<Q.storage&&(M+=A-Ot),H===0&&(V=M),M+=Q.storage}let G=I.type==="int"?Int32Array:I.type==="uint"?Uint32Array:Float32Array;I.__data=new G((M-V)/Float32Array.BYTES_PER_ELEMENT),I.__offset=V}}let C=M%A;return C>0&&(M+=A-C),y.__size=M,y.__cache={},this}function x(y,w){let M={boundary:0,storage:0};return typeof y=="number"||typeof y=="boolean"?(M.boundary=4,M.storage=4):y.isVector2?(M.boundary=8,M.storage=8):y.isVector3||y.isColor?(M.boundary=16,M.storage=12):y.isVector4?(M.boundary=16,M.storage=16):y.isMatrix3?(M.boundary=16,M.storage=48):y.isMatrix4?(M.boundary=16,M.storage=64):y.isTexture?Ut("WebGLRenderer: Texture samplers can not be part of an uniforms group."):ArrayBuffer.isView(y)?(M.boundary=16,M.storage=y.byteLength):Ut("WebGLRenderer: Unsupported uniform value type.",y),w===!0&&(M.boundary=16,M.storage=Math.ceil(M.storage/16)*16),M}function f(y){let w=y.target;w.removeEventListener("dispose",f),i.deleteBuffer(s[w.id]),delete s[w.id],delete r[w.id]}function _(){for(let y in s)i.deleteBuffer(s[y]);s={},r={}}return{bind:a,update:o,dispose:_}}var Ax=new Uint16Array([12469,15057,12620,14925,13266,14620,13807,14376,14323,13990,14545,13625,14713,13328,14840,12882,14931,12528,14996,12233,15039,11829,15066,11525,15080,11295,15085,10976,15082,10705,15073,10495,13880,14564,13898,14542,13977,14430,14158,14124,14393,13732,14556,13410,14702,12996,14814,12596,14891,12291,14937,11834,14957,11489,14958,11194,14943,10803,14921,10506,14893,10278,14858,9960,14484,14039,14487,14025,14499,13941,14524,13740,14574,13468,14654,13106,14743,12678,14818,12344,14867,11893,14889,11509,14893,11180,14881,10751,14852,10428,14812,10128,14765,9754,14712,9466,14764,13480,14764,13475,14766,13440,14766,13347,14769,13070,14786,12713,14816,12387,14844,11957,14860,11549,14868,11215,14855,10751,14825,10403,14782,10044,14729,9651,14666,9352,14599,9029,14967,12835,14966,12831,14963,12804,14954,12723,14936,12564,14917,12347,14900,11958,14886,11569,14878,11247,14859,10765,14828,10401,14784,10011,14727,9600,14660,9289,14586,8893,14508,8533,15111,12234,15110,12234,15104,12216,15092,12156,15067,12010,15028,11776,14981,11500,14942,11205,14902,10752,14861,10393,14812,9991,14752,9570,14682,9252,14603,8808,14519,8445,14431,8145,15209,11449,15208,11451,15202,11451,15190,11438,15163,11384,15117,11274,15055,10979,14994,10648,14932,10343,14871,9936,14803,9532,14729,9218,14645,8742,14556,8381,14461,8020,14365,7603,15273,10603,15272,10607,15267,10619,15256,10631,15231,10614,15182,10535,15118,10389,15042,10167,14963,9787,14883,9447,14800,9115,14710,8665,14615,8318,14514,7911,14411,7507,14279,7198,15314,9675,15313,9683,15309,9712,15298,9759,15277,9797,15229,9773,15166,9668,15084,9487,14995,9274,14898,8910,14800,8539,14697,8234,14590,7790,14479,7409,14367,7067,14178,6621,15337,8619,15337,8631,15333,8677,15325,8769,15305,8871,15264,8940,15202,8909,15119,8775,15022,8565,14916,8328,14804,8009,14688,7614,14569,7287,14448,6888,14321,6483,14088,6171,15350,7402,15350,7419,15347,7480,15340,7613,15322,7804,15287,7973,15229,8057,15148,8012,15046,7846,14933,7611,14810,7357,14682,7069,14552,6656,14421,6316,14251,5948,14007,5528,15356,5942,15356,5977,15353,6119,15348,6294,15332,6551,15302,6824,15249,7044,15171,7122,15070,7050,14949,6861,14818,6611,14679,6349,14538,6067,14398,5651,14189,5311,13935,4958,15359,4123,15359,4153,15356,4296,15353,4646,15338,5160,15311,5508,15263,5829,15188,6042,15088,6094,14966,6001,14826,5796,14678,5543,14527,5287,14377,4985,14133,4586,13869,4257,15360,1563,15360,1642,15358,2076,15354,2636,15341,3350,15317,4019,15273,4429,15203,4732,15105,4911,14981,4932,14836,4818,14679,4621,14517,4386,14359,4156,14083,3795,13808,3437,15360,122,15360,137,15358,285,15355,636,15344,1274,15322,2177,15281,2765,15215,3223,15120,3451,14995,3569,14846,3567,14681,3466,14511,3305,14344,3121,14037,2800,13753,2467,15360,0,15360,1,15359,21,15355,89,15346,253,15325,479,15287,796,15225,1148,15133,1492,15008,1749,14856,1882,14685,1886,14506,1783,14324,1608,13996,1398,13702,1183]),Hn=null;function Tx(){return Hn===null&&(Hn=new ar(Ax,16,16,Ai,Dn),Hn.name="DFG_LUT",Hn.minFilter=en,Hn.magFilter=en,Hn.wrapS=Bn,Hn.wrapT=Bn,Hn.generateMipmaps=!1,Hn.needsUpdate=!0),Hn}var qo=class{constructor(t={}){let{canvas:e=Bu(),context:n=null,depth:s=!0,stencil:r=!1,alpha:a=!1,antialias:o=!1,premultipliedAlpha:l=!0,preserveDrawingBuffer:c=!1,powerPreference:h="default",failIfMajorPerformanceCaveat:d=!1,reversedDepthBuffer:u=!1,outputBufferType:m=on}=t;this.isWebGLRenderer=!0;let p;if(n!==null){if(typeof WebGLRenderingContext<"u"&&n instanceof WebGLRenderingContext)throw new Error("THREE.WebGLRenderer: WebGL 1 is not supported since r163.");p=n.getContextAttributes().alpha}else p=a;let x=m,f=new Set([fo,uo,ho]),_=new Set([on,Ln,Ls,Xi,oo,lo]),y=new Uint32Array(4),w=new Int32Array(4),M={textures:[],min:[],max:[],resolution:[]},A=null,C=null,v=[],b=[],D=null;this.domElement=e,this.debug={checkShaderErrors:!0,diagnostics:{keywords:!1},onShaderError:null},this.autoClear=!0,this.autoClearColor=!0,this.autoClearDepth=!0,this.autoClearStencil=!0,this.sortObjects=!0,this.clippingPlanes=[],this.localClippingEnabled=!1,this.toneMapping=Vn,this.toneMappingExposure=1,this.transmissionResolutionScale=1;let E=this,P=!1,I=null,F=null,L=null,V=null;this._outputColorSpace=hn;let G=0,H=0,st=null,q=-1,Q=null,it=new re,St=new re,Ot=null,tt=new Ht(0),dt=0,Mt=e.width,Pt=e.height,gt=1,Bt=null,oe=null,It=new re(0,0,Mt,Pt),jt=new re(0,0,Mt,Pt),Kt=!1,Dt=new zn,de=new Ba,ne=!1,Se=!1,le=new Jt,Re=new O,ve=new re,Me={background:null,fog:null,environment:null,overrideMaterial:null,isScene:!0},we=!1;function Ee(){return st===null?gt:1}let k=n;function pe(T,B){return e.getContext(T,B)}let Xt,ie,pt,me,$,rt,R,S,z,ot,et,ct,ht,J,j,ut,U,nt,N,Z,K,lt,ft;try{let T={alpha:!0,depth:s,stencil:r,antialias:o,premultipliedAlpha:l,preserveDrawingBuffer:c,powerPreference:h,failIfMajorPerformanceCaveat:d};if("setAttribute"in e&&e.setAttribute("data-engine",`three.js r${"187"}`),e.addEventListener("webglcontextlost",At,!1),e.addEventListener("webglcontextrestored",kt,!1),e.addEventListener("webglcontextcreationerror",xt,!1),k===null){let B="webgl2";if(k=pe(B,T),k===null)throw pe(B)?new Error("THREE.WebGLRenderer: Error creating WebGL context with your selected attributes."):new Error("THREE.WebGLRenderer: Error creating WebGL context.")}Nt()}catch(T){throw e.removeEventListener("webglcontextlost",At,!1),e.removeEventListener("webglcontextrestored",kt,!1),e.removeEventListener("webglcontextcreationerror",xt,!1),zt("WebGLRenderer: "+T.message),T}function Nt(){Xt=new B0(k),Xt.init(),K=new yx(k,Xt),ie=new T0(k,Xt,t,K),pt=new xx(k,Xt),ie.reversedDepthBuffer&&u&&pt.buffers.depth.setReversed(!0),F=k.createFramebuffer(),L=k.createFramebuffer(),V=k.createFramebuffer(),me=new V0(k),$=new sx,rt=new vx(k,Xt,pt,$,ie,K,me),R=new O0(E),S=new Gp(k),lt=new E0(k,S),z=new k0(k,S,me,lt),ot=new G0(k,z,S,lt,me),nt=new H0(k,ie,rt),j=new C0($),et=new ix(E,R,Xt,ie,lt,j),ct=new wx(E,$),ht=new ax,J=new dx(Xt),U=new w0(E,R,pt,ot,p,l),ut=new _x(E,ot,ie),ft=new Ex(k,me,ie,pt),N=new A0(k,Xt,me),Z=new z0(k,Xt,me),me.programs=et.programs,E.capabilities=ie,E.extensions=Xt,E.properties=$,E.renderLists=ht,E.shadowMap=ut,E.state=pt,E.info=me}x!==on&&(D=new $0(x,e.width,e.height,o,s,r));let at=new Oc(E,k);this.xr=at,this.getContext=function(){return k},this.getContextAttributes=function(){return k.getContextAttributes()},this.forceContextLoss=function(){let T=Xt.get("WEBGL_lose_context");T&&T.loseContext()},this.forceContextRestore=function(){let T=Xt.get("WEBGL_lose_context");T&&T.restoreContext()},this.getPixelRatio=function(){return gt},this.setPixelRatio=function(T){T!==void 0&&(gt=T,this.setSize(Mt,Pt,!1))},this.getSize=function(T){return T.set(Mt,Pt)},this.setSize=function(T,B,Y=!0){if(at.isPresenting){Ut("WebGLRenderer: Can't change size while VR device is presenting.");return}Mt=T,Pt=B,e.width=Math.floor(T*gt),e.height=Math.floor(B*gt),Y===!0&&(e.style.width=T+"px",e.style.height=B+"px"),D!==null&&D.setSize(e.width,e.height),this.setViewport(0,0,T,B)},this.getDrawingBufferSize=function(T){return T.set(Mt*gt,Pt*gt).floor()},this.setDrawingBufferSize=function(T,B,Y){Mt=T,Pt=B,gt=Y,e.width=Math.floor(T*Y),e.height=Math.floor(B*Y),this.setViewport(0,0,T,B)},this.setEffects=function(T){if(x===on){zt("WebGLRenderer: setEffects() requires outputBufferType set to HalfFloatType or FloatType.");return}if(T){for(let B=0;B<T.length;B++)if(T[B].isOutputPass===!0){Ut("WebGLRenderer: OutputPass is not needed in setEffects(). Tone mapping and color space conversion are applied automatically.");break}}D.setEffects(T||[])},this.getCurrentViewport=function(T){return T.copy(it)},this.getViewport=function(T){return T.copy(It)},this.setViewport=function(T,B,Y,W){T.isVector4?It.set(T.x,T.y,T.z,T.w):It.set(T,B,Y,W),pt.viewport(it.copy(It).multiplyScalar(Ee()).round())},this.getScissor=function(T){return T.copy(jt)},this.setScissor=function(T,B,Y,W){T.isVector4?jt.set(T.x,T.y,T.z,T.w):jt.set(T,B,Y,W),pt.scissor(St.copy(jt).multiplyScalar(Ee()).round())},this.getScissorTest=function(){return Kt},this.setScissorTest=function(T){pt.setScissorTest(Kt=T)},this.setOpaqueSort=function(T){Bt=T},this.setTransparentSort=function(T){oe=T},this.getClearColor=function(T){return T.copy(U.getClearColor())},this.setClearColor=function(){U.setClearColor(...arguments)},this.getClearAlpha=function(){return U.getClearAlpha()},this.setClearAlpha=function(){U.setClearAlpha(...arguments)},this.clear=function(T=!0,B=!0,Y=!0){let W=0;if(T){let X=!1;if(st!==null){let _t=st.texture.format;X=f.has(_t)}if(X){let _t=st.texture.type,Tt=_.has(_t),mt=U.getClearColor(),bt=U.getClearAlpha(),Lt=mt.r,Gt=mt.g,qt=mt.b;Tt?(y[0]=Lt,y[1]=Gt,y[2]=qt,y[3]=bt,k.clearBufferuiv(k.COLOR,0,y)):(w[0]=Lt,w[1]=Gt,w[2]=qt,w[3]=bt,k.clearBufferiv(k.COLOR,0,w))}else W|=k.COLOR_BUFFER_BIT}B&&(W|=k.DEPTH_BUFFER_BIT,this.state.buffers.depth.setMask(!0)),Y&&(W|=k.STENCIL_BUFFER_BIT,this.state.buffers.stencil.setMask(4294967295)),W!==0&&k.clear(W)},this.clearColor=function(){this.clear(!0,!1,!1)},this.clearDepth=function(){this.clear(!1,!0,!1)},this.clearStencil=function(){this.clear(!1,!1,!0)},this.setNodesHandler=function(T){T.setRenderer(this),I=T},this.dispose=function(){e.removeEventListener("webglcontextlost",At,!1),e.removeEventListener("webglcontextrestored",kt,!1),e.removeEventListener("webglcontextcreationerror",xt,!1),U.dispose(),ht.dispose(),J.dispose(),rt.dispose(),$.dispose(),R.dispose(),ot.dispose(),z.dispose(),lt.dispose(),ft.dispose(),et.dispose(),at.dispose(),at.removeEventListener("sessionstart",fh),at.removeEventListener("sessionend",ph),Di.stop()};function At(T){T.preventDefault(),nr("WebGLRenderer: Context Lost."),P=!0}function kt(){nr("WebGLRenderer: Context Restored."),P=!1;let T=me.autoReset,B=ut.enabled,Y=ut.autoUpdate,W=ut.needsUpdate,X=ut.type;Nt(),me.autoReset=T,ut.enabled=B,ut.autoUpdate=Y,ut.needsUpdate=W,ut.type=X}function xt(T){zt("WebGLRenderer: A WebGL context could not be created. Reason: ",T.statusMessage)}function ae(T){let B=T.target;B.removeEventListener("dispose",ae),Ue(B)}function Ue(T){hi(T),$.remove(T)}function hi(T){let B=$.get(T).programs;B!==void 0&&(B.forEach(function(Y){et.releaseProgram(Y)}),T.isShaderMaterial&&et.releaseShaderCache(T))}this.renderBufferDirect=function(T,B,Y,W,X,_t){B===null&&(B=Me);let Tt=X.isMesh&&X.matrixWorld.determinantAffine()<0,mt=Vf(T,B,Y,W,X);pt.setMaterial(W,Tt);let bt=Y.index,Lt=1;if(W.wireframe===!0){if(bt=z.getWireframeAttribute(Y),bt===void 0)return;Lt=2}let Gt=Y.drawRange,qt=Y.attributes.position,Ct=Gt.start*Lt,Yt=(Gt.start+Gt.count)*Lt;_t!==null&&(Ct=Math.max(Ct,_t.start*Lt),Yt=Math.min(Yt,(_t.start+_t.count)*Lt)),bt!==null?(Ct=Math.max(Ct,0),Yt=Math.min(Yt,bt.count)):qt!=null&&(Ct=Math.max(Ct,0),Yt=Math.min(Yt,qt.count));let Te=Yt-Ct;if(Te<0||Te===1/0)return;lt.setup(X,W,mt,Y,bt);let fe,he=N;if(bt!==null&&(fe=S.get(bt),he=Z,he.setIndex(fe)),X.isMesh)W.wireframe===!0?(pt.setLineWidth(W.wireframeLinewidth*Ee()),he.setMode(k.LINES)):he.setMode(k.TRIANGLES);else if(X.isLine){let Xe=W.linewidth;Xe===void 0&&(Xe=1),pt.setLineWidth(Xe*Ee()),X.isLineSegments?he.setMode(k.LINES):X.isLineLoop?he.setMode(k.LINE_LOOP):he.setMode(k.LINE_STRIP)}else X.isPoints?he.setMode(k.POINTS):X.isSprite&&he.setMode(k.TRIANGLES);if(X.isBatchedMesh)if(Xt.get("WEBGL_multi_draw"))he.renderMultiDraw(X._multiDrawStarts,X._multiDrawCounts,X._multiDrawCount);else{let Xe=X._multiDrawStarts,Rt=X._multiDrawCounts,Qe=X._multiDrawCount,te=bt?S.get(bt).bytesPerElement:1,Ni=$.get(W).currentProgram.getUniforms();for(let qe=0;qe<Qe;qe++)Ni.setValue(k,"_gl_DrawID",qe),he.render(Xe[qe]/te,Rt[qe])}else if(X.isInstancedMesh)he.renderInstances(Ct,Te,X.count);else if(Y.isInstancedBufferGeometry){let Xe=Y._maxInstanceCount!==void 0?Y._maxInstanceCount:1/0,Rt=Math.min(Y.instanceCount,Xe);he.renderInstances(Ct,Te,Rt)}else he.render(Ct,Te)};function dh(T,B,Y,W){I!==null&&T.isNodeMaterial&&I.setObject(W,T),ne===!0&&j.setState(T,Y,!1),T.transparent===!0&&T.side===pn&&T.forceSinglePass===!1?(T.side=Ve,T.needsUpdate=!0,Hs(T,B,W),T.side=Ei,T.needsUpdate=!0,Hs(T,B,W),T.side=pn):Hs(T,B,W)}this.compile=function(T,B,Y=null){Y===null&&(Y=T),I!==null&&I.renderStart(T,B,Y),C=J.get(Y),C.init(B),b.push(C),Y.traverseVisible(function(X){X.isLight&&X.layers.test(B.layers)&&(C.pushLight(X),X.castShadow&&C.pushShadow(X))}),T!==Y&&T.traverseVisible(function(X){X.isLight&&X.layers.test(B.layers)&&(C.pushLight(X),X.castShadow&&C.pushShadow(X))}),C.setupLights(),I!==null&&I.updateLights(C.state.lightsArray),Se=this.localClippingEnabled,ne=j.init(this.clippingPlanes,Se),ne===!0&&j.setGlobalState(this.clippingPlanes,B),I!==null&&ut.render(C.state.shadowsArray,Y,B);let W=new Set;return T.traverse(function(X){if(!(X.isMesh||X.isPoints||X.isLine||X.isSprite))return;let _t=X.material;if(_t)if(Array.isArray(_t))for(let Tt=0;Tt<_t.length;Tt++){let mt=_t[Tt];dh(mt,Y,B,X),W.add(mt)}else dh(_t,Y,B,X),W.add(_t)}),C=b.pop(),I!==null&&I.renderEnd(),W},this.compileAsync=function(T,B,Y=null){let W=this.compile(T,B,Y);return new Promise(X=>{function _t(){if(W.forEach(function(Tt){let bt=$.get(Tt).currentProgram;(bt===void 0||bt.isReady())&&W.delete(Tt)}),W.size===0){X(T);return}setTimeout(_t,10)}Xt.get("KHR_parallel_shader_compile")!==null?_t():setTimeout(_t,10)})};let gl=null;function kf(T){gl&&gl(T)}function fh(){Di.stop()}function ph(){Di.start()}let Di=new dd;Di.setAnimationLoop(kf),typeof self<"u"&&Di.setContext(self),this.setAnimationLoop=function(T){gl=T,at.setAnimationLoop(T),T===null?Di.stop():Di.start()},at.addEventListener("sessionstart",fh),at.addEventListener("sessionend",ph),this.render=function(T,B){if(B!==void 0&&B.isCamera!==!0){zt("WebGLRenderer.render: camera is not an instance of THREE.Camera.");return}if(P===!0)return;I!==null&&I.renderStart(T,B);let Y=at.enabled===!0&&at.isPresenting===!0,W=D!==null&&(st===null||Y)&&D.begin(E,st);if(T.matrixWorldAutoUpdate===!0&&T.updateMatrixWorld(),B.parent===null&&B.matrixWorldAutoUpdate===!0&&B.updateMatrixWorld(),at.enabled===!0&&at.isPresenting===!0&&(D===null||D.isCompositing()===!1)&&(at.cameraAutoUpdate===!0&&at.updateCamera(B),B=at.getCamera()),T.isScene===!0&&T.onBeforeRender(E,T,B,st),C=J.get(T,b.length),C.init(B),C.state.textureUnits=rt.getTextureUnits(),b.push(C),le.multiplyMatrices(B.projectionMatrix,B.matrixWorldInverse),B.isArrayCamera?de.setFromArrayCamera(B):Dt.setFromProjectionMatrix(le,_n,B.reversedDepth),Se=this.localClippingEnabled,ne=j.init(this.clippingPlanes,Se),A=ht.get(T,v.length),A.init(),v.push(A),this.info.render.frame++,at.enabled===!0&&at.isPresenting===!0){let Tt=E.xr.getDepthSensingMesh();Tt!==null&&_l(Tt,B,-1/0,E.sortObjects)}_l(T,B,0,E.sortObjects),A.finish(),I!==null&&I.updateLights(C.state.lightsArray),E.sortObjects===!0&&A.sort(Bt,oe),we=at.enabled===!1||at.isPresenting===!1||at.hasDepthSensing()===!1,we&&U.addToRenderList(A,T),this.info.autoReset===!0&&this.info.reset(),ne===!0&&j.beginShadows();let X=C.state.shadowsArray;if(ut.render(X,T,B),ne===!0&&j.endShadows(),(W&&D.hasRenderPass())===!1){let Tt=A.opaque,mt=A.transmissive;if(C.setupLights(),B.isArrayCamera){let bt=B.cameras;if(mt.length>0)for(let Lt=0,Gt=bt.length;Lt<Gt;Lt++){let qt=bt[Lt];gh(Tt,mt,T,qt)}we&&U.render(T);for(let Lt=0,Gt=bt.length;Lt<Gt;Lt++){let qt=bt[Lt];mh(A,T,qt,qt.viewport)}}else mt.length>0&&gh(Tt,mt,T,B),we&&U.render(T),mh(A,T,B)}st!==null&&H===0&&(rt.updateMultisampleRenderTarget(st),rt.updateRenderTargetMipmap(st)),W&&D.end(E),T.isScene===!0&&T.onAfterRender(E,T,B),lt.resetDefaultState(),q=-1,Q=null,b.pop(),b.length>0?(C=b[b.length-1],rt.setTextureUnits(C.state.textureUnits),ne===!0&&j.setGlobalState(E.clippingPlanes,C.state.camera)):C=null,v.pop(),v.length>0?A=v[v.length-1]:A=null,I!==null&&I.renderEnd()};function _l(T,B,Y,W){if(T.visible===!1)return;if(T.layers.test(B.layers)){if(T.isGroup)Y=T.renderOrder;else if(T.isLOD)T.autoUpdate===!0&&T.update(B);else if(T.isLight)C.pushLight(T),T.castShadow&&C.pushShadow(T);else if(T.isSprite){let Tt=B.isArrayCamera?de:Dt;if(!T.frustumCulled||T.intersectsFrustum(Tt)){W&&ve.setFromMatrixPosition(T.matrixWorld).applyMatrix4(le);let mt=ot.update(T),bt=T.material;bt.visible&&A.push(T,mt,bt,Y,ve.z,null,B)}}else if(T.isMesh||T.isLine||T.isPoints){let Tt=B.isArrayCamera?de:Dt;if(!T.frustumCulled||T.intersectsFrustum(Tt)){let mt=ot.update(T),bt=T.material;if(W&&(T.boundingSphere!==void 0?(T.boundingSphere===null&&T.computeBoundingSphere(),ve.copy(T.boundingSphere.center)):(mt.boundingSphere===null&&mt.computeBoundingSphere(),ve.copy(mt.boundingSphere.center)),ve.applyMatrix4(T.matrixWorld).applyMatrix4(le)),Array.isArray(bt)){let Lt=mt.groups;for(let Gt=0,qt=Lt.length;Gt<qt;Gt++){let Ct=Lt[Gt],Yt=bt[Ct.materialIndex];Yt&&Yt.visible&&A.push(T,mt,Yt,Y,ve.z,Ct,B)}}else bt.visible&&A.push(T,mt,bt,Y,ve.z,null,B)}}}let _t=T.children;for(let Tt=0,mt=_t.length;Tt<mt;Tt++)_l(_t[Tt],B,Y,W)}function mh(T,B,Y,W){let{opaque:X,transmissive:_t,transparent:Tt}=T;C.setupLightsView(Y),ne===!0&&j.setGlobalState(E.clippingPlanes,Y),W&&pt.viewport(it.copy(W)),X.length>0&&Yr(X,B,Y),_t.length>0&&Yr(_t,B,Y),Tt.length>0&&Yr(Tt,B,Y),pt.buffers.depth.setTest(!0),pt.buffers.depth.setMask(!0),pt.buffers.color.setMask(!0),pt.setPolygonOffset(!1)}function gh(T,B,Y,W){if((Y.isScene===!0?Y.overrideMaterial:null)!==null)return;if(C.state.transmissionRenderTarget[W.id]===void 0){let Ct=Xt.has("EXT_color_buffer_half_float")||Xt.has("EXT_color_buffer_float");C.state.transmissionRenderTarget[W.id]=new dn(1,1,{generateMipmaps:!0,type:Ct?Dn:on,minFilter:si,samples:Math.max(4,ie.samples),stencilBuffer:r,resolveDepthBuffer:!1,resolveStencilBuffer:!1,storeMultisampledDepthBuffer:!1,storeMultisampledStencilBuffer:!1,colorSpace:Zt.workingColorSpace})}let _t=C.state.transmissionRenderTarget[W.id],Tt=W.viewport||it;_t.setSize(Tt.z*E.transmissionResolutionScale,Tt.w*E.transmissionResolutionScale);let mt=E.getRenderTarget(),bt=E.getActiveCubeFace(),Lt=E.getActiveMipmapLevel();E.setRenderTarget(_t),E.getClearColor(tt),dt=E.getClearAlpha(),dt<1&&E.setClearColor(16777215,.5),E.clear(),we&&U.render(Y);let Gt=E.toneMapping;E.toneMapping=Vn;let qt=W.viewport;if(W.viewport!==void 0&&(W.viewport=void 0),C.setupLightsView(W),ne===!0&&j.setGlobalState(E.clippingPlanes,W),Yr(T,Y,W),rt.updateMultisampleRenderTarget(_t),rt.updateRenderTargetMipmap(_t),Xt.has("WEBGL_multisampled_render_to_texture")===!1){let Ct=!1;for(let Yt=0,Te=B.length;Yt<Te;Yt++){let fe=B[Yt],{object:he,geometry:Xe,material:Rt,group:Qe}=fe;if(Rt.side===pn&&he.layers.test(W.layers)){let te=Rt.side;Rt.side=Ve,Rt.needsUpdate=!0,_h(he,Y,W,Xe,Rt,Qe),Rt.side=te,Rt.needsUpdate=!0,Ct=!0}}Ct===!0&&(rt.updateMultisampleRenderTarget(_t),rt.updateRenderTargetMipmap(_t))}E.setRenderTarget(mt,bt,Lt),E.setClearColor(tt,dt),qt!==void 0&&(W.viewport=qt),E.toneMapping=Gt}function Yr(T,B,Y){let W=B.isScene===!0?B.overrideMaterial:null;for(let X=0,_t=T.length;X<_t;X++){let Tt=T[X],{object:mt,geometry:bt,group:Lt}=Tt,Gt=Tt.material;Gt.allowOverride===!0&&W!==null&&(Gt=W),mt.layers.test(Y.layers)&&_h(mt,B,Y,bt,Gt,Lt)}}function _h(T,B,Y,W,X,_t){I!==null&&X.isNodeMaterial&&I.setObject(T,X),T.onBeforeRender(E,B,Y,W,X,_t),T.modelViewMatrix.multiplyMatrices(Y.matrixWorldInverse,T.matrixWorld),T.normalMatrix.getNormalMatrix(T.modelViewMatrix),X.onBeforeRender(E,B,Y,W,T,_t),X.transparent===!0&&X.side===pn&&X.forceSinglePass===!1?(X.side=Ve,X.needsUpdate=!0,E.renderBufferDirect(Y,B,W,X,T,_t),X.side=Ei,X.needsUpdate=!0,E.renderBufferDirect(Y,B,W,X,T,_t),X.side=pn):E.renderBufferDirect(Y,B,W,X,T,_t),T.onAfterRender(E,B,Y,W,X,_t)}function xh(T){let B=0;for(let Y of T)Y.texture!==null&&B++;return B}function Hs(T,B,Y){B.isScene!==!0&&(B=Me);let W=$.get(T),X=C.state.lights,_t=C.state.shadowsArray,Tt=X.state.version,mt=et.getParameters(T,X.state,_t,B,Y,C.state.lightProbeGridArray),bt=et.getProgramCacheKey(mt),Lt=W.programs;W.environment=T.isMeshStandardMaterial||T.isMeshLambertMaterial||T.isMeshPhongMaterial?B.environment:null,W.fog=B.fog;let Gt=T.isMeshStandardMaterial||T.isMeshLambertMaterial&&!T.envMap||T.isMeshPhongMaterial&&!T.envMap;W.envMap=R.get(T.envMap||W.environment,Gt),W.envMapRotation=W.environment!==null&&T.envMap===null?B.environmentRotation:T.envMapRotation,Lt===void 0&&(T.addEventListener("dispose",ae),Lt=new Map,W.programs=Lt,W.programVariants=new Map);let qt=Lt.get(bt);if(qt!==void 0){if(W.currentProgram===qt&&W.lightsStateVersion===Tt)return yh(T,mt),qt}else mt.uniforms=et.getUniforms(T),I!==null&&T.isNodeMaterial&&I.build(T,Y,mt),T.onBeforeCompile(mt,E),qt=et.acquireProgram(mt,bt),Lt.set(bt,qt),W.uniforms=mt.uniforms;let Ct=W.uniforms;return(!T.isShaderMaterial&&!T.isRawShaderMaterial||T.clipping===!0)&&(Ct.clippingPlanes=j.uniform),yh(T,mt),W.needsLights=Gf(T),W.lightsStateVersion=Tt,W.needsLights&&(Ct.ambientLightColor.value=X.state.ambient,Ct.lightProbe.value=X.state.probe,Ct.sunLights.value=X.state.sun,Ct.sunLightShadows.value=X.state.sunShadow,Ct.directionalLights.value=X.state.directional,Ct.directionalLightShadows.value=X.state.directionalShadow,Ct.spotLights.value=X.state.spot,Ct.spotLightShadows.value=X.state.spotShadow,Ct.rectAreaLights.value=X.state.rectArea,Ct.ltc_1.value=X.state.rectAreaLTC1,Ct.ltc_2.value=X.state.rectAreaLTC2,Ct.pointLights.value=X.state.point,Ct.pointLightShadows.value=X.state.pointShadow,Ct.hemisphereLights.value=X.state.hemi,Ct.sunShadowMatrix.value=X.state.sunShadowMatrix,Ct.sunShadowCascade.value=X.state.sunShadowCascade,Ct.directionalShadowMatrix.value=X.state.directionalShadowMatrix,Ct.spotLightMatrix.value=X.state.spotLightMatrix,Ct.spotLightMap.value=X.state.spotLightMap,Ct.pointShadowMatrix.value=X.state.pointShadowMatrix),W.numLightProbeGrids=xh(C.state.lightProbeGridArray),W.currentProgram=qt,W.uniformsList=null,qt}function zf(T,B,Y,W,X){let _t=$.get(T),Tt=_t.currentProgram.id+","+W+","+X,mt=_t.programVariants.get(Tt);return mt===void 0?(mt=Hs(T,B,Y),_t.programVariants.set(Tt,mt)):(_t.currentProgram=mt,_t.uniformsList=null,_t.outputColorSpace=W,_t.toneMapping=X),mt}function vh(T){if(T.uniformsList===null){let B=T.currentProgram.getUniforms();T.uniformsList=Ds.seqWithValue(B.seq,T.uniforms)}return T.uniformsList}function yh(T,B){let Y=$.get(T);Y.outputColorSpace=B.outputColorSpace,Y.batching=B.batching,Y.batchingColor=B.batchingColor,Y.instancing=B.instancing,Y.instancingColor=B.instancingColor,Y.instancingMorph=B.instancingMorph,Y.skinning=B.skinning,Y.morphTargets=B.morphTargets,Y.morphNormals=B.morphNormals,Y.morphColors=B.morphColors,Y.morphTargetsCount=B.morphTargetsCount,Y.numClippingPlanes=B.numClippingPlanes,Y.numIntersection=B.numClipIntersection,Y.vertexAlphas=B.vertexAlphas,Y.vertexTangents=B.vertexTangents,Y.toneMapping=B.toneMapping}function Vf(T,B,Y,W,X){B.isScene!==!0&&(B=Me),rt.resetTextureUnits();let _t=B.fog,Tt=W.isMeshStandardMaterial||W.isMeshLambertMaterial||W.isMeshPhongMaterial?B.environment:null,mt=st===null?E.outputColorSpace:st.isXRRenderTarget===!0?st.texture.colorSpace:Zt.workingColorSpace,bt=W.isMeshStandardMaterial||W.isMeshLambertMaterial&&!W.envMap||W.isMeshPhongMaterial&&!W.envMap,Lt=R.get(W.envMap||Tt,bt),Gt=W.vertexColors===!0&&!!Y.attributes.color&&Y.attributes.color.itemSize===4,qt=!!Y.attributes.tangent&&(!!W.normalMap||W.anisotropy>0),Ct=!!Y.morphAttributes.position,Yt=!!Y.morphAttributes.normal,Te=!!Y.morphAttributes.color,fe=Vn;W.toneMapped&&(st===null||st.isXRRenderTarget===!0)&&(fe=E.toneMapping);let he=Y.morphAttributes.position||Y.morphAttributes.normal||Y.morphAttributes.color,Xe=he!==void 0?he.length:0,Rt=$.get(W),Qe=C.state.lights;if(ne===!0&&(Se===!0||T!==Q)){let ye=T===Q&&W.id===q;j.setState(W,T,ye)}let te=!1,Ni=!1;W.version===Rt.__version?Rt.needsLights&&Rt.lightsStateVersion!==Qe.state.version||X.isBatchedMesh&&Rt.batching===!1||!X.isBatchedMesh&&Rt.batching===!0||X.isBatchedMesh&&Rt.batchingColor===!0&&X._colorsTexture===null||X.isBatchedMesh&&Rt.batchingColor===!1&&X._colorsTexture!==null||X.isInstancedMesh&&Rt.instancing===!1||!X.isInstancedMesh&&Rt.instancing===!0||X.isSkinnedMesh&&Rt.skinning===!1||!X.isSkinnedMesh&&Rt.skinning===!0||X.isInstancedMesh&&Rt.instancingColor===!0&&X.instanceColor===null||X.isInstancedMesh&&Rt.instancingColor===!1&&X.instanceColor!==null||X.isInstancedMesh&&Rt.instancingMorph===!0&&X.morphTexture===null||X.isInstancedMesh&&Rt.instancingMorph===!1&&X.morphTexture!==null||Rt.envMap!==Lt||W.fog===!0&&Rt.fog!==_t||Rt.numClippingPlanes!==void 0&&(Rt.numClippingPlanes!==j.numPlanes||Rt.numIntersection!==j.numIntersection)||Rt.vertexAlphas!==Gt||Rt.vertexTangents!==qt||Rt.morphTargets!==Ct||Rt.morphNormals!==Yt||Rt.morphColors!==Te||Rt.morphTargetsCount!==Xe||Rt.numLightProbeGrids!==xh(C.state.lightProbeGridArray)?te=!0:(Rt.outputColorSpace!==mt||Rt.toneMapping!==fe)&&(Ni=!0):(te=!0,Rt.__version=W.version);let qe=Rt.currentProgram;(te===!0||Ni===!0)&&(qe=Ni===!0?zf(W,B,X,mt,fe):Hs(W,B,X),I&&W.isNodeMaterial&&I.onUpdateProgram(W,qe,Rt));let Zr=!1,ui=!1,Ui=!1,Qt=qe.getUniforms(),ze=Rt.uniforms;if(pt.useProgram(qe.program)&&(Zr=!0,ui=!0,Ui=!0),W.id!==q&&(q=W.id,ui=!0),Zr||Q!==T){pt.buffers.depth.getReversed()&&T.reversedDepth!==!0&&(T._reversedDepth=!0,T.updateProjectionMatrix()),Qt.setValue(k,"projectionMatrix",T.projectionMatrix),Qt.setValue(k,"viewMatrix",T.matrixWorldInverse);let Fe=Qt.map.cameraPosition;Fe!==void 0&&Fe.setValue(k,Re.setFromMatrixPosition(T.matrixWorld)),ie.logarithmicDepthBuffer&&Qt.setValue(k,"logDepthBufFC",2/(Math.log(T.far+1)/Math.LN2)),(W.isMeshPhongMaterial||W.isMeshToonMaterial||W.isMeshLambertMaterial||W.isMeshBasicMaterial||W.isMeshStandardMaterial||W.isShaderMaterial)&&Qt.setValue(k,"isOrthographic",T.isOrthographicCamera===!0),Q!==T&&(Q=T,ui=!0,Ui=!0)}if(Rt.needsLights&&(Qe.state.sunShadowMap.length>0&&Qt.setValue(k,"sunShadowMap",Qe.state.sunShadowMap,rt),Qe.state.directionalShadowMap.length>0&&Qt.setValue(k,"directionalShadowMap",Qe.state.directionalShadowMap,rt),Qe.state.spotShadowMap.length>0&&Qt.setValue(k,"spotShadowMap",Qe.state.spotShadowMap,rt),Qe.state.pointShadowMap.length>0&&Qt.setValue(k,"pointShadowMap",Qe.state.pointShadowMap,rt)),X.isSkinnedMesh){Qt.setOptional(k,X,"bindMatrix"),Qt.setOptional(k,X,"bindMatrixInverse");let ye=X.skeleton;ye&&(ye.boneTexture===null&&ye.computeBoneTexture(),Qt.setValue(k,"boneTexture",ye.boneTexture,rt))}X.isBatchedMesh&&(Qt.setOptional(k,X,"batchingTexture"),Qt.setValue(k,"batchingTexture",X._matricesTexture,rt),Qt.setOptional(k,X,"batchingIdTexture"),Qt.setValue(k,"batchingIdTexture",X._indirectTexture,rt),Qt.setOptional(k,X,"batchingColorTexture"),X._colorsTexture!==null&&Qt.setValue(k,"batchingColorTexture",X._colorsTexture,rt));let wn=Y.morphAttributes;if((wn.position!==void 0||wn.normal!==void 0||wn.color!==void 0)&&nt.update(X,Y,qe),(ui||Rt.receiveShadow!==X.receiveShadow)&&(Rt.receiveShadow=X.receiveShadow,Qt.setValue(k,"receiveShadow",X.receiveShadow)),(W.isMeshStandardMaterial||W.isMeshLambertMaterial||W.isMeshPhongMaterial)&&W.envMap===null&&B.environment!==null&&(ze.envMapIntensity.value=B.environmentIntensity),ze.dfgLUT!==void 0&&(ze.dfgLUT.value=Tx()),ui){if(Qt.setValue(k,"toneMappingExposure",E.toneMappingExposure),Rt.needsLights&&Hf(ze,Ui),_t&&W.fog===!0&&ct.refreshFogUniforms(ze,_t),ct.refreshMaterialUniforms(ze,W,gt,Pt,C.state.transmissionRenderTarget[T.id]),Rt.needsLights&&Rt.numLightProbeGrids>0){let ye=M,Fe=0;for(let Yn of C.state.lightProbeGridArray)Yn.texture!==null&&(ye.textures[Fe]=Yn.texture,ye.min[Fe]=Yn.boundingBox.min,ye.max[Fe]=Yn.boundingBox.max,ye.resolution[Fe]=Yn.resolution,Fe++);for(let Yn in ye)ye[Yn].length=Fe;ze.probesSH.value=ye.textures,ze.probesMin.value=ye.min,ze.probesMax.value=ye.max,ze.probesResolution.value=ye.resolution}Ds.upload(k,vh(Rt),ze,rt)}if(W.isShaderMaterial&&W.uniformsNeedUpdate===!0&&(Ds.upload(k,vh(Rt),ze,rt),W.uniformsNeedUpdate=!1),W.isSpriteMaterial&&Qt.setValue(k,"center",X.center),Qt.setValue(k,"modelViewMatrix",X.modelViewMatrix),Qt.setValue(k,"normalMatrix",X.normalMatrix),Qt.setValue(k,"modelMatrix",X.matrixWorld),W.uniformsGroups!==void 0){let ye=W.uniformsGroups;for(let Fe=0,Yn=ye.length;Fe<Yn;Fe++){let Sh=ye[Fe];ft.update(Sh,qe),ft.bind(Sh,qe)}}return qe}function Hf(T,B){T.ambientLightColor.needsUpdate=B,T.lightProbe.needsUpdate=B,T.sunLights.needsUpdate=B,T.sunLightShadows.needsUpdate=B,T.directionalLights.needsUpdate=B,T.directionalLightShadows.needsUpdate=B,T.pointLights.needsUpdate=B,T.pointLightShadows.needsUpdate=B,T.spotLights.needsUpdate=B,T.spotLightShadows.needsUpdate=B,T.rectAreaLights.needsUpdate=B,T.hemisphereLights.needsUpdate=B}function Gf(T){return T.isMeshLambertMaterial||T.isMeshToonMaterial||T.isMeshPhongMaterial||T.isMeshStandardMaterial||T.isShadowMaterial||T.isShaderMaterial&&T.lights===!0}this.getActiveCubeFace=function(){return G},this.getActiveMipmapLevel=function(){return H},this.getRenderTarget=function(){return st},this.setRenderTargetTextures=function(T,B,Y){let W=$.get(T);W.__autoAllocateDepthBuffer=T.resolveDepthBuffer===!1,W.__autoAllocateDepthBuffer===!1&&(W.__useRenderToTexture=!1),$.get(T.texture).__webglTexture=B,$.get(T.depthTexture).__webglTexture=W.__autoAllocateDepthBuffer?void 0:Y,W.__hasExternalTextures=!0},this.setRenderTargetFramebuffer=function(T,B){let Y=$.get(T);Y.__webglFramebuffer=B,Y.__useDefaultFramebuffer=B===void 0},this.setRenderTarget=function(T,B=0,Y=0){st=T,G=B,H=Y;let W=null,X=!1,_t=!1;if(T){let mt=$.get(T);if(mt.__useDefaultFramebuffer!==void 0){pt.bindFramebuffer(k.FRAMEBUFFER,mt.__webglFramebuffer),it.copy(T.viewport),St.copy(T.scissor),Ot=T.scissorTest,pt.viewport(it),pt.scissor(St),pt.setScissorTest(Ot),q=-1;return}else if(mt.__webglFramebuffer===void 0)rt.setupRenderTarget(T);else if(mt.__hasExternalTextures)rt.rebindTextures(T,$.get(T.texture).__webglTexture,$.get(T.depthTexture).__webglTexture);else if(T.depthBuffer){let Gt=T.depthTexture;if(mt.__boundDepthTexture!==Gt){if(Gt!==null&&$.has(Gt)&&(T.width!==Gt.image.width||T.height!==Gt.image.height))throw new Error("THREE.WebGLRenderer: Attached DepthTexture is initialized to the incorrect size.");rt.setupDepthRenderbuffer(T)}}let bt=T.texture;(bt.isData3DTexture||bt.isDataArrayTexture||bt.isCompressedArrayTexture)&&(_t=!0);let Lt=$.get(T).__webglFramebuffer;T.isWebGLCubeRenderTarget?(Array.isArray(Lt[B])?W=Lt[B][Y]:W=Lt[B],X=!0):T.samples>0&&rt.useMultisampledRTT(T)===!1?W=$.get(T).__webglMultisampledFramebuffer:Array.isArray(Lt)?W=Lt[Y]:W=Lt,it.copy(T.viewport),St.copy(T.scissor),Ot=T.scissorTest}else it.copy(It).multiplyScalar(gt).floor(),St.copy(jt).multiplyScalar(gt).floor(),Ot=Kt;if(Y!==0&&(W=F),pt.bindFramebuffer(k.FRAMEBUFFER,W)&&pt.drawBuffers(T,W),pt.viewport(it),pt.scissor(St),pt.setScissorTest(Ot),X){let mt=$.get(T.texture);k.framebufferTexture2D(k.FRAMEBUFFER,k.COLOR_ATTACHMENT0,k.TEXTURE_CUBE_MAP_POSITIVE_X+B,mt.__webglTexture,Y)}else if(_t){let mt=B;for(let bt=0;bt<T.textures.length;bt++){let Lt=$.get(T.textures[bt]);k.framebufferTextureLayer(k.FRAMEBUFFER,k.COLOR_ATTACHMENT0+bt,Lt.__webglTexture,Y,mt)}}else if(T!==null&&Y!==0){let mt=$.get(T.texture);k.framebufferTexture2D(k.FRAMEBUFFER,k.COLOR_ATTACHMENT0,k.TEXTURE_2D,mt.__webglTexture,Y)}q=-1};function bh(T){let B=$.get(T);return(B.__readFormat!==T.format||B.__readType!==T.type)&&(B.__readFormat=T.format,B.__readType=T.type,B.__formatReadable=ie.textureFormatReadable(T.format),B.__typeReadable=ie.textureTypeReadable(T.type)),B}this.readRenderTargetPixels=function(T,B,Y,W,X,_t,Tt,mt=0){if(!(T&&T.isWebGLRenderTarget)){zt("WebGLRenderer.readRenderTargetPixels: renderTarget is not THREE.WebGLRenderTarget.");return}let bt=$.get(T).__webglFramebuffer;if(T.isWebGLCubeRenderTarget&&Tt!==void 0&&(bt=bt[Tt],Array.isArray(bt)&&(bt=bt[0])),bt){pt.bindFramebuffer(k.FRAMEBUFFER,bt);try{let Lt=T.textures[mt],Gt=Lt.format,qt=Lt.type;T.textures.length>1&&k.readBuffer(k.COLOR_ATTACHMENT0+mt);let Ct=bh(Lt);if(Ct.__formatReadable===!1){zt("WebGLRenderer.readRenderTargetPixels: renderTarget is not in RGBA or implementation defined format.");return}if(Ct.__typeReadable===!1){zt("WebGLRenderer.readRenderTargetPixels: renderTarget is not in UnsignedByteType or implementation defined type.");return}B>=0&&B<=T.width-W&&Y>=0&&Y<=T.height-X&&k.readPixels(B,Y,W,X,K.convert(Gt),K.convert(qt),_t)}finally{let Lt=st!==null?$.get(st).__webglFramebuffer:null;pt.bindFramebuffer(k.FRAMEBUFFER,Lt)}}},this.readRenderTargetPixelsAsync=async function(T,B,Y,W,X,_t,Tt,mt=0){if(!(T&&T.isWebGLRenderTarget))throw new Error("THREE.WebGLRenderer.readRenderTargetPixels: renderTarget is not THREE.WebGLRenderTarget.");let bt=$.get(T).__webglFramebuffer;if(T.isWebGLCubeRenderTarget&&Tt!==void 0&&(bt=bt[Tt],Array.isArray(bt)&&(bt=bt[0])),bt)if(B>=0&&B<=T.width-W&&Y>=0&&Y<=T.height-X){pt.bindFramebuffer(k.FRAMEBUFFER,bt);let Lt=T.textures[mt],Gt=Lt.format,qt=Lt.type;T.textures.length>1&&k.readBuffer(k.COLOR_ATTACHMENT0+mt);let Ct=bh(Lt);if(Ct.__formatReadable===!1)throw new Error("THREE.WebGLRenderer.readRenderTargetPixelsAsync: renderTarget is not in RGBA or implementation defined format.");if(Ct.__typeReadable===!1)throw new Error("THREE.WebGLRenderer.readRenderTargetPixelsAsync: renderTarget is not in UnsignedByteType or implementation defined type.");let Yt=k.createBuffer();k.bindBuffer(k.PIXEL_PACK_BUFFER,Yt),k.bufferData(k.PIXEL_PACK_BUFFER,_t.byteLength,k.STREAM_READ),k.readPixels(B,Y,W,X,K.convert(Gt),K.convert(qt),0),k.bindBuffer(k.PIXEL_PACK_BUFFER,null);let Te=st!==null?$.get(st).__webglFramebuffer:null;pt.bindFramebuffer(k.FRAMEBUFFER,Te);let fe=k.fenceSync(k.SYNC_GPU_COMMANDS_COMPLETE,0);return k.flush(),await zu(k,fe,4),k.bindBuffer(k.PIXEL_PACK_BUFFER,Yt),k.getBufferSubData(k.PIXEL_PACK_BUFFER,0,_t),k.bindBuffer(k.PIXEL_PACK_BUFFER,null),k.deleteBuffer(Yt),k.deleteSync(fe),_t}else throw new Error("THREE.WebGLRenderer.readRenderTargetPixelsAsync: requested read bounds are out of range.")},this.copyFramebufferToTexture=function(T,B=null,Y=0){let W=Math.pow(2,-Y),X=Math.floor(T.image.width*W),_t=Math.floor(T.image.height*W),Tt=B!==null?B.x:0,mt=B!==null?B.y:0;rt.setTexture2D(T,0),k.copyTexSubImage2D(k.TEXTURE_2D,Y,0,0,Tt,mt,X,_t),pt.unbindTexture()},this.copyTextureToTexture=function(T,B,Y=null,W=null,X=0,_t=0){let Tt,mt,bt,Lt,Gt,qt,Ct,Yt,Te,fe=T.isCompressedTexture?T.mipmaps[_t]:T.image;if(Y!==null)Tt=Y.max.x-Y.min.x,mt=Y.max.y-Y.min.y,bt=Y.isBox3?Y.max.z-Y.min.z:1,Lt=Y.min.x,Gt=Y.min.y,qt=Y.isBox3?Y.min.z:0;else{let Qt=Math.pow(2,-X);Tt=Math.floor(fe.width*Qt),mt=Math.floor(fe.height*Qt),T.isDataArrayTexture?bt=fe.depth:T.isData3DTexture?bt=Math.floor(fe.depth*Qt):bt=1,Lt=0,Gt=0,qt=0}W!==null?(Ct=W.x,Yt=W.y,Te=W.z):(Ct=0,Yt=0,Te=0);let he=K.convert(B.format),Xe=K.convert(B.type),Rt;B.isData3DTexture?(rt.setTexture3D(B,0),Rt=k.TEXTURE_3D):B.isDataArrayTexture||B.isCompressedArrayTexture?(rt.setTexture2DArray(B,0),Rt=k.TEXTURE_2D_ARRAY):(rt.setTexture2D(B,0),Rt=k.TEXTURE_2D),pt.activeTexture(k.TEXTURE0),pt.pixelStorei(k.UNPACK_FLIP_Y_WEBGL,B.flipY),pt.pixelStorei(k.UNPACK_PREMULTIPLY_ALPHA_WEBGL,B.premultiplyAlpha),pt.pixelStorei(k.UNPACK_ALIGNMENT,B.unpackAlignment);let Qe=pt.getParameter(k.UNPACK_ROW_LENGTH),te=pt.getParameter(k.UNPACK_IMAGE_HEIGHT),Ni=pt.getParameter(k.UNPACK_SKIP_PIXELS),qe=pt.getParameter(k.UNPACK_SKIP_ROWS),Zr=pt.getParameter(k.UNPACK_SKIP_IMAGES);pt.pixelStorei(k.UNPACK_ROW_LENGTH,fe.width),pt.pixelStorei(k.UNPACK_IMAGE_HEIGHT,fe.height),pt.pixelStorei(k.UNPACK_SKIP_PIXELS,Lt),pt.pixelStorei(k.UNPACK_SKIP_ROWS,Gt),pt.pixelStorei(k.UNPACK_SKIP_IMAGES,qt);let ui=T.isDataArrayTexture||T.isData3DTexture,Ui=B.isDataArrayTexture||B.isData3DTexture;if(T.isDepthTexture){let Qt=$.get(T),ze=$.get(B),wn=$.get(Qt.__renderTarget),ye=$.get(ze.__renderTarget);pt.bindFramebuffer(k.READ_FRAMEBUFFER,wn.__webglFramebuffer),pt.bindFramebuffer(k.DRAW_FRAMEBUFFER,ye.__webglFramebuffer);for(let Fe=0;Fe<bt;Fe++)ui&&(k.framebufferTextureLayer(k.READ_FRAMEBUFFER,k.COLOR_ATTACHMENT0,$.get(T).__webglTexture,X,qt+Fe),k.framebufferTextureLayer(k.DRAW_FRAMEBUFFER,k.COLOR_ATTACHMENT0,$.get(B).__webglTexture,_t,Te+Fe)),k.blitFramebuffer(Lt,Gt,Lt+Tt,Gt+mt,Ct,Yt,Ct+Tt,Yt+mt,k.DEPTH_BUFFER_BIT,k.NEAREST);pt.bindFramebuffer(k.READ_FRAMEBUFFER,null),pt.bindFramebuffer(k.DRAW_FRAMEBUFFER,null)}else if(X!==0||T.isRenderTargetTexture||$.has(T)){let Qt=$.get(T),ze=$.get(B);pt.bindFramebuffer(k.READ_FRAMEBUFFER,L),pt.bindFramebuffer(k.DRAW_FRAMEBUFFER,V);for(let wn=0;wn<bt;wn++)ui?k.framebufferTextureLayer(k.READ_FRAMEBUFFER,k.COLOR_ATTACHMENT0,Qt.__webglTexture,X,qt+wn):k.framebufferTexture2D(k.READ_FRAMEBUFFER,k.COLOR_ATTACHMENT0,k.TEXTURE_2D,Qt.__webglTexture,X),Ui?k.framebufferTextureLayer(k.DRAW_FRAMEBUFFER,k.COLOR_ATTACHMENT0,ze.__webglTexture,_t,Te+wn):k.framebufferTexture2D(k.DRAW_FRAMEBUFFER,k.COLOR_ATTACHMENT0,k.TEXTURE_2D,ze.__webglTexture,_t),X!==0?k.blitFramebuffer(Lt,Gt,Lt+Tt,Gt+mt,Ct,Yt,Ct+Tt,Yt+mt,k.COLOR_BUFFER_BIT,k.NEAREST):Ui?k.copyTexSubImage3D(Rt,_t,Ct,Yt,Te+wn,Lt,Gt,Tt,mt):k.copyTexSubImage2D(Rt,_t,Ct,Yt,Lt,Gt,Tt,mt);pt.bindFramebuffer(k.READ_FRAMEBUFFER,null),pt.bindFramebuffer(k.DRAW_FRAMEBUFFER,null)}else Ui?T.isDataTexture||T.isData3DTexture?k.texSubImage3D(Rt,_t,Ct,Yt,Te,Tt,mt,bt,he,Xe,fe.data):B.isCompressedArrayTexture?k.compressedTexSubImage3D(Rt,_t,Ct,Yt,Te,Tt,mt,bt,he,fe.data):k.texSubImage3D(Rt,_t,Ct,Yt,Te,Tt,mt,bt,he,Xe,fe):T.isDataTexture?k.texSubImage2D(k.TEXTURE_2D,_t,Ct,Yt,Tt,mt,he,Xe,fe.data):T.isCompressedTexture?k.compressedTexSubImage2D(k.TEXTURE_2D,_t,Ct,Yt,fe.width,fe.height,he,fe.data):k.texSubImage2D(k.TEXTURE_2D,_t,Ct,Yt,Tt,mt,he,Xe,fe);pt.pixelStorei(k.UNPACK_ROW_LENGTH,Qe),pt.pixelStorei(k.UNPACK_IMAGE_HEIGHT,te),pt.pixelStorei(k.UNPACK_SKIP_PIXELS,Ni),pt.pixelStorei(k.UNPACK_SKIP_ROWS,qe),pt.pixelStorei(k.UNPACK_SKIP_IMAGES,Zr),_t===0&&B.generateMipmaps===!0&&B.mipmapsAutoUpdate===!0&&k.generateMipmap(Rt),pt.unbindTexture()},this.initRenderTarget=function(T){$.get(T).__webglFramebuffer===void 0&&rt.setupRenderTarget(T)},this.initTexture=function(T){T.isCubeTexture?rt.setTextureCube(T,0):T.isData3DTexture?rt.setTexture3D(T,0):T.isDataArrayTexture||T.isCompressedArrayTexture?rt.setTexture2DArray(T,0):rt.setTexture2D(T,0),pt.unbindTexture()},this.resetState=function(){G=0,H=0,st=null,pt.reset(),lt.reset()},typeof __THREE_DEVTOOLS__<"u"&&__THREE_DEVTOOLS__.dispatchEvent(new CustomEvent("observe",{detail:this}))}get coordinateSystem(){return _n}get outputColorSpace(){return this._outputColorSpace}set outputColorSpace(t){this._outputColorSpace=t;let e=this.getContext();e.drawingBufferColorSpace=Zt._getDrawingBufferColorSpace(t),e.unpackColorSpace=Zt._getUnpackColorSpace()}};var Bc={type:"change"},Vc={type:"start"},Hc={type:"end"},Jo=1e-6,ee={NONE:-1,ROTATE:0,ZOOM:1,PAN:2,TOUCH_ROTATE:3,TOUCH_ZOOM_PAN:4},jo=new Ft,Ci=new Ft,Rx=new O,Ko=new O,kc=new O,Ri=new xn,Qo=new O,tl=new O,zc=new O,el=new O,nl=class extends Ar{constructor(t,e=null){super(t,e),this.screen={left:0,top:0,width:0,height:0},this.rotateSpeed=1,this.zoomSpeed=1.2,this.panSpeed=.3,this.rollSpeed=1,this.noRotate=!1,this.noZoom=!1,this.noPan=!1,this.multiTouchRoll=!1,this.staticMoving=!1,this.dynamicDampingFactor=.2,this.minDistance=0,this.maxDistance=1/0,this.minZoom=0,this.maxZoom=1/0,this.keys=["KeyA","KeyS","KeyD"],this.mouseButtons={LEFT:wi.ROTATE,MIDDLE:wi.DOLLY,RIGHT:wi.PAN},this.target=new O,this.state=ee.NONE,this.keyState=ee.NONE,this._lastPosition=new O,this._lastUp=new O,this._lastZoom=1,this._touchZoomDistanceStart=0,this._touchZoomDistanceEnd=0,this._touchRollAngle=0,this._touchRollPointerIds="",this._lastAngle=0,this._lastRollAngle=0,this._eye=new O,this._movePrev=new Ft,this._moveCurr=new Ft,this._lastAxis=new O,this._zoomStart=new Ft,this._zoomEnd=new Ft,this._panStart=new Ft,this._panEnd=new Ft,this._pointers=[],this._pointerPositions={},this._onPointerMove=Ix.bind(this),this._onPointerDown=Px.bind(this),this._onPointerUp=Lx.bind(this),this._onPointerCancel=Dx.bind(this),this._onContextMenu=zx.bind(this),this._onMouseWheel=kx.bind(this),this._onKeyDown=Ux.bind(this),this._onKeyUp=Nx.bind(this),this._onTouchStart=Vx.bind(this),this._onTouchMove=Hx.bind(this),this._onTouchEnd=Gx.bind(this),this._onMouseDown=Fx.bind(this),this._onMouseMove=Ox.bind(this),this._onMouseUp=Bx.bind(this),this._target0=this.target.clone(),this._position0=this.object.position.clone(),this._up0=this.object.up.clone(),this._zoom0=this.object.zoom,e!==null&&(this.connect(e),this.handleResize()),this.update()}connect(t){super.connect(t),window.addEventListener("keydown",this._onKeyDown),window.addEventListener("keyup",this._onKeyUp),this.domElement.addEventListener("pointerdown",this._onPointerDown),this.domElement.addEventListener("pointercancel",this._onPointerCancel),this.domElement.addEventListener("wheel",this._onMouseWheel,{passive:!1}),this.domElement.addEventListener("contextmenu",this._onContextMenu),this.domElement.style.touchAction="none"}disconnect(){window.removeEventListener("keydown",this._onKeyDown),window.removeEventListener("keyup",this._onKeyUp),this.domElement.removeEventListener("pointerdown",this._onPointerDown),this.domElement.ownerDocument.removeEventListener("pointermove",this._onPointerMove),this.domElement.ownerDocument.removeEventListener("pointerup",this._onPointerUp),this.domElement.removeEventListener("pointercancel",this._onPointerCancel),this.domElement.removeEventListener("wheel",this._onMouseWheel),this.domElement.removeEventListener("contextmenu",this._onContextMenu),this.domElement.style.touchAction=""}dispose(){this.disconnect()}handleResize(){let t=this.domElement.getBoundingClientRect(),e=this.domElement.ownerDocument.documentElement;this.screen.left=t.left+window.pageXOffset-e.clientLeft,this.screen.top=t.top+window.pageYOffset-e.clientTop,this.screen.width=t.width,this.screen.height=t.height}update(){if(this._eye.subVectors(this.object.position,this.target),this.noRotate||(this._rotateCamera(),this.multiTouchRoll===!0&&this._rollCamera()),this.noZoom||this._zoomCamera(),this.noPan||this._panCamera(),this.object.position.addVectors(this.target,this._eye),this.object.isPerspectiveCamera){this._checkDistances(),this.object.lookAt(this.target);let t=this._lastPosition.distanceToSquared(this.object.position)>Jo,e=this._lastUp.distanceToSquared(this.object.up)>Jo;(t||e)&&(this.dispatchEvent(Bc),this._lastPosition.copy(this.object.position),this._lastUp.copy(this.object.up))}else if(this.object.isOrthographicCamera){this.object.lookAt(this.target);let t=this._lastPosition.distanceToSquared(this.object.position)>Jo,e=this._lastUp.distanceToSquared(this.object.up)>Jo,n=this._lastZoom!==this.object.zoom;(t||e||n)&&(this.dispatchEvent(Bc),this._lastPosition.copy(this.object.position),this._lastUp.copy(this.object.up),this._lastZoom=this.object.zoom)}else console.warn("THREE.TrackballControls: Unsupported camera type.")}reset(){this.state=ee.NONE,this.keyState=ee.NONE,this.target.copy(this._target0),this.object.position.copy(this._position0),this.object.up.copy(this._up0),this.object.zoom=this._zoom0,this.object.updateProjectionMatrix(),this._eye.subVectors(this.object.position,this.target),this.object.lookAt(this.target),this.dispatchEvent(Bc),this._lastPosition.copy(this.object.position),this._lastUp.copy(this.object.up),this._lastZoom=this.object.zoom}_panCamera(){if(Ci.copy(this._panEnd).sub(this._panStart),Ci.lengthSq()){if(this.object.isOrthographicCamera){let t=(this.object.right-this.object.left)/this.object.zoom/this.domElement.clientWidth,e=(this.object.top-this.object.bottom)/this.object.zoom/this.domElement.clientWidth;Ci.x*=t,Ci.y*=e}Ci.multiplyScalar(this._eye.length()*this.panSpeed),Ko.copy(this._eye).cross(this.object.up).setLength(Ci.x),Ko.add(Rx.copy(this.object.up).setLength(Ci.y)),this.object.position.add(Ko),this.target.add(Ko),this.staticMoving?this._panStart.copy(this._panEnd):this._panStart.add(Ci.subVectors(this._panEnd,this._panStart).multiplyScalar(this.dynamicDampingFactor))}}_rotateCamera(){el.set(this._moveCurr.x-this._movePrev.x,this._moveCurr.y-this._movePrev.y,0);let t=el.length();t?(this._eye.copy(this.object.position).sub(this.target),Qo.copy(this._eye).normalize(),tl.copy(this.object.up).normalize(),zc.crossVectors(tl,Qo).normalize(),tl.setLength(this._moveCurr.y-this._movePrev.y),zc.setLength(this._moveCurr.x-this._movePrev.x),el.copy(tl.add(zc)),kc.crossVectors(el,this._eye).normalize(),t*=this.rotateSpeed,Ri.setFromAxisAngle(kc,t),this._eye.applyQuaternion(Ri),this.object.up.applyQuaternion(Ri),this._lastAxis.copy(kc),this._lastAngle=t):!this.staticMoving&&this._lastAngle&&(this._lastAngle*=Math.sqrt(1-this.dynamicDampingFactor),this._eye.copy(this.object.position).sub(this.target),Ri.setFromAxisAngle(this._lastAxis,this._lastAngle),this._eye.applyQuaternion(Ri),this.object.up.applyQuaternion(Ri)),this._movePrev.copy(this._moveCurr)}_rollCamera(){let t=this._getTouchRollAngle();if(t)this._lastRollAngle=t*this.rollSpeed;else if(!this.staticMoving&&this._lastRollAngle)this._lastRollAngle*=Math.sqrt(1-this.dynamicDampingFactor);else return;Qo.copy(this._eye).normalize(),Ri.setFromAxisAngle(Qo,this._lastRollAngle),this.object.up.applyQuaternion(Ri)}_getTouchRollAngle(){let t=this._pointers[0],e=this._pointers[1];if(e===void 0||t.pointerType!=="touch"||e.pointerType!=="touch")return this._touchRollPointerIds="",0;let n=`${t.pointerId},${e.pointerId}`,s=this._pointerPositions[t.pointerId],r=this._pointerPositions[e.pointerId],a=Math.atan2(r.y-s.y,r.x-s.x);if(n!==this._touchRollPointerIds)return this._touchRollPointerIds=n,this._touchRollAngle=a,0;let o=a-this._touchRollAngle;return this._touchRollAngle=a,o>Math.PI?o-=2*Math.PI:o<-Math.PI&&(o+=2*Math.PI),o}_zoomCamera(){let t;this.state===ee.TOUCH_ZOOM_PAN?(t=this._touchZoomDistanceStart/this._touchZoomDistanceEnd,this._touchZoomDistanceStart=this._touchZoomDistanceEnd,this.object.isPerspectiveCamera?this._eye.multiplyScalar(t):this.object.isOrthographicCamera?(this.object.zoom=je.clamp(this.object.zoom/t,this.minZoom,this.maxZoom),this._lastZoom!==this.object.zoom&&this.object.updateProjectionMatrix()):console.warn("THREE.TrackballControls: Unsupported camera type")):(t=1+(this._zoomEnd.y-this._zoomStart.y)*this.zoomSpeed,t!==1&&t>0&&(this.object.isPerspectiveCamera?this._eye.multiplyScalar(t):this.object.isOrthographicCamera?(this.object.zoom=je.clamp(this.object.zoom/t,this.minZoom,this.maxZoom),this._lastZoom!==this.object.zoom&&this.object.updateProjectionMatrix()):console.warn("THREE.TrackballControls: Unsupported camera type")),this.staticMoving?this._zoomStart.copy(this._zoomEnd):this._zoomStart.y+=(this._zoomEnd.y-this._zoomStart.y)*this.dynamicDampingFactor)}_getMouseOnScreen(t,e){return jo.set((t-this.screen.left)/this.screen.width,(e-this.screen.top)/this.screen.height),jo}_getMouseOnCircle(t,e){return jo.set((t-this.screen.width*.5-this.screen.left)/(this.screen.width*.5),(this.screen.height+2*(this.screen.top-e))/this.screen.width),jo}_addPointer(t){this._pointers.push(t)}_removePointer(t){delete this._pointerPositions[t.pointerId];for(let e=0;e<this._pointers.length;e++)if(this._pointers[e].pointerId==t.pointerId){this._pointers.splice(e,1);return}}_trackPointer(t){let e=this._pointerPositions[t.pointerId];e===void 0&&(e=new Ft,this._pointerPositions[t.pointerId]=e),e.set(t.pageX,t.pageY)}_getSecondPointerPosition(t){let e=t.pointerId===this._pointers[0].pointerId?this._pointers[1]:this._pointers[0];return this._pointerPositions[e.pointerId]}_checkDistances(){(!this.noZoom||!this.noPan)&&(this._eye.lengthSq()>this.maxDistance*this.maxDistance&&(this.object.position.addVectors(this.target,this._eye.setLength(this.maxDistance)),this._zoomStart.copy(this._zoomEnd)),this._eye.lengthSq()<this.minDistance*this.minDistance&&(this.object.position.addVectors(this.target,this._eye.setLength(this.minDistance)),this._zoomStart.copy(this._zoomEnd)))}};function Px(i){this.enabled!==!1&&(this._pointers.length===0&&(this.domElement.setPointerCapture(i.pointerId),this.domElement.ownerDocument.addEventListener("pointermove",this._onPointerMove),this.domElement.ownerDocument.addEventListener("pointerup",this._onPointerUp)),this._addPointer(i),i.pointerType==="touch"?this._onTouchStart(i):this._onMouseDown(i))}function Ix(i){this.enabled!==!1&&(i.pointerType==="touch"?this._onTouchMove(i):this._onMouseMove(i))}function Lx(i){this.enabled!==!1&&(i.pointerType==="touch"?this._onTouchEnd(i):this._onMouseUp(),this._removePointer(i),this._pointers.length===0&&(this.domElement.releasePointerCapture(i.pointerId),this.domElement.ownerDocument.removeEventListener("pointermove",this._onPointerMove),this.domElement.ownerDocument.removeEventListener("pointerup",this._onPointerUp)))}function Dx(i){this._removePointer(i)}function Nx(){this.enabled!==!1&&(this.keyState=ee.NONE,window.addEventListener("keydown",this._onKeyDown))}function Ux(i){this.enabled!==!1&&(window.removeEventListener("keydown",this._onKeyDown),this.keyState===ee.NONE&&(i.code===this.keys[ee.ROTATE]&&!this.noRotate?this.keyState=ee.ROTATE:i.code===this.keys[ee.ZOOM]&&!this.noZoom?this.keyState=ee.ZOOM:i.code===this.keys[ee.PAN]&&!this.noPan&&(this.keyState=ee.PAN)))}function Fx(i){let t;switch(i.button){case 0:t=this.mouseButtons.LEFT;break;case 1:t=this.mouseButtons.MIDDLE;break;case 2:t=this.mouseButtons.RIGHT;break;default:t=-1}switch(t){case wi.DOLLY:this.state=ee.ZOOM;break;case wi.ROTATE:this.state=ee.ROTATE;break;case wi.PAN:this.state=ee.PAN;break;default:this.state=ee.NONE}let e=this.keyState!==ee.NONE?this.keyState:this.state;e===ee.ROTATE&&!this.noRotate?(this._moveCurr.copy(this._getMouseOnCircle(i.pageX,i.pageY)),this._movePrev.copy(this._moveCurr)):e===ee.ZOOM&&!this.noZoom?(this._zoomStart.copy(this._getMouseOnScreen(i.pageX,i.pageY)),this._zoomEnd.copy(this._zoomStart)):e===ee.PAN&&!this.noPan&&(this._panStart.copy(this._getMouseOnScreen(i.pageX,i.pageY)),this._panEnd.copy(this._panStart)),this.dispatchEvent(Vc)}function Ox(i){let t=this.keyState!==ee.NONE?this.keyState:this.state;t===ee.ROTATE&&!this.noRotate?this._moveCurr.copy(this._getMouseOnCircle(i.pageX,i.pageY)):t===ee.ZOOM&&!this.noZoom?this._zoomEnd.copy(this._getMouseOnScreen(i.pageX,i.pageY)):t===ee.PAN&&!this.noPan&&this._panEnd.copy(this._getMouseOnScreen(i.pageX,i.pageY))}function Bx(){this.state=ee.NONE,this.dispatchEvent(Hc)}function kx(i){if(this.enabled!==!1&&this.noZoom!==!0){switch(i.preventDefault(),i.deltaMode){case 2:this._zoomStart.y-=i.deltaY*.025;break;case 1:this._zoomStart.y-=i.deltaY*.01;break;default:this._zoomStart.y-=i.deltaY*25e-5;break}this.dispatchEvent(Vc),this.dispatchEvent(Hc)}}function zx(i){this.enabled!==!1&&i.preventDefault()}function Vx(i){switch(this._trackPointer(i),this._pointers.length){case 1:this.state=ee.TOUCH_ROTATE,this._moveCurr.copy(this._getMouseOnCircle(this._pointers[0].pageX,this._pointers[0].pageY)),this._movePrev.copy(this._moveCurr);break;default:this.state=ee.TOUCH_ZOOM_PAN;let t=this._pointers[0].pageX-this._pointers[1].pageX,e=this._pointers[0].pageY-this._pointers[1].pageY;this._touchZoomDistanceEnd=this._touchZoomDistanceStart=Math.sqrt(t*t+e*e);let n=(this._pointers[0].pageX+this._pointers[1].pageX)/2,s=(this._pointers[0].pageY+this._pointers[1].pageY)/2;this._panStart.copy(this._getMouseOnScreen(n,s)),this._panEnd.copy(this._panStart);break}this.dispatchEvent(Vc)}function Hx(i){switch(this._trackPointer(i),this._pointers.length){case 1:this._moveCurr.copy(this._getMouseOnCircle(i.pageX,i.pageY));break;default:let t=this._getSecondPointerPosition(i),e=i.pageX-t.x,n=i.pageY-t.y;this._touchZoomDistanceEnd=Math.sqrt(e*e+n*n);let s=(i.pageX+t.x)/2,r=(i.pageY+t.y)/2;this._panEnd.copy(this._getMouseOnScreen(s,r));break}}function Gx(i){switch(this._pointers.length){case 0:this.state=ee.NONE;break;case 1:this.state=ee.TOUCH_ROTATE,this._moveCurr.copy(this._getMouseOnCircle(i.pageX,i.pageY)),this._movePrev.copy(this._moveCurr);break;case 2:this.state=ee.TOUCH_ZOOM_PAN;for(let t=0;t<this._pointers.length;t++)if(this._pointers[t].pointerId!==i.pointerId){let e=this._pointerPositions[this._pointers[t].pointerId];this._moveCurr.copy(this._getMouseOnCircle(e.x,e.y)),this._movePrev.copy(this._moveCurr);break}break}this.dispatchEvent(Hc)}var il=class extends Vi{constructor(){super(),this.name="RoomEnvironment",this.position.y=-3.5;let t=new xi;t.deleteAttribute("uv");let e=new vi({side:Ve}),n=new vi,s=new yr(16777215,900,28,2);s.position.set(.418,16.199,.3),this.add(s);let r=new xe(t,e);r.position.set(-.757,13.219,.717),r.scale.set(31.713,28.305,28.591),this.add(r);let a=new lr(t,n,6),o=new Ie;o.position.set(-10.906,2.009,1.846),o.rotation.set(0,-.195,0),o.scale.set(2.328,7.905,4.651),o.updateMatrix(),a.setMatrixAt(0,o.matrix),o.position.set(-5.607,-.754,-.758),o.rotation.set(0,.994,0),o.scale.set(1.97,1.534,3.955),o.updateMatrix(),a.setMatrixAt(1,o.matrix),o.position.set(6.167,.857,7.803),o.rotation.set(0,.561,0),o.scale.set(3.927,6.285,3.687),o.updateMatrix(),a.setMatrixAt(2,o.matrix),o.position.set(-2.017,.018,6.124),o.rotation.set(0,.333,0),o.scale.set(2.002,4.566,2.064),o.updateMatrix(),a.setMatrixAt(3,o.matrix),o.position.set(2.291,-.756,-2.621),o.rotation.set(0,-.286,0),o.scale.set(1.546,1.552,1.496),o.updateMatrix(),a.setMatrixAt(4,o.matrix),o.position.set(-2.193,-.369,-5.547),o.rotation.set(0,.516,0),o.scale.set(3.875,3.487,2.986),o.updateMatrix(),a.setMatrixAt(5,o.matrix),this.add(a);let l=new xe(t,Fs(50));l.position.set(-16.116,14.37,8.208),l.scale.set(.1,2.428,2.739),this.add(l);let c=new xe(t,Fs(50));c.position.set(-16.109,18.021,-8.207),c.scale.set(.1,2.425,2.751),this.add(c);let h=new xe(t,Fs(17));h.position.set(14.904,12.198,-1.832),h.scale.set(.15,4.265,6.331),this.add(h);let d=new xe(t,Fs(43));d.position.set(-.462,8.89,14.52),d.scale.set(4.38,5.441,.088),this.add(d);let u=new xe(t,Fs(20));u.position.set(3.235,11.486,-12.541),u.scale.set(2.5,2,.1),this.add(u);let m=new xe(t,Fs(100));m.position.set(0,20,0),m.scale.set(1,.1,1),this.add(m)}dispose(){let t=new Set;this.traverse(e=>{e.isMesh&&(t.add(e.geometry),t.add(e.material))});for(let e of t)e.dispose()}};function Fs(i){return new mr({color:0,emissive:16777215,emissiveIntensity:i})}var Md=new _e,sl=new O,Os=class extends Sr{constructor(){super(),this.isLineSegmentsGeometry=!0,this.type="LineSegmentsGeometry";let t=[-1,2,0,1,2,0,-1,1,0,1,1,0,-1,0,0,1,0,0,-1,-1,0,1,-1,0],e=[-1,2,1,2,-1,1,1,1,-1,-1,1,-1,-1,-2,1,-2],n=[0,2,1,2,3,1,2,4,3,4,5,3,4,6,5,6,7,5];this.setIndex(n),this.setAttribute("position",new Pe(t,3)),this.setAttribute("uv",new Pe(e,2))}applyMatrix4(t){let e=this.attributes.instanceStart,n=this.attributes.instanceEnd;return e!==void 0&&(e.applyMatrix4(t),n.applyMatrix4(t),e.needsUpdate=!0),this.boundingBox!==null&&this.computeBoundingBox(),this.boundingSphere!==null&&this.computeBoundingSphere(),this}setPositions(t){let e;t instanceof Float32Array?e=t:Array.isArray(t)&&(e=new Float32Array(t));let n=new Mi(e,6,1);return this.setAttribute("instanceStart",new Pn(n,3,0)),this.setAttribute("instanceEnd",new Pn(n,3,3)),this.instanceCount=this.attributes.instanceStart.count,this.computeBoundingBox(),this.computeBoundingSphere(),this}setColors(t){let e;t instanceof Float32Array?e=t:Array.isArray(t)&&(e=new Float32Array(t));let n=new Mi(e,6,1);return this.setAttribute("instanceColorStart",new Pn(n,3,0)),this.setAttribute("instanceColorEnd",new Pn(n,3,3)),this}fromWireframeGeometry(t){return this.setPositions(t.attributes.position.array),this}fromEdgesGeometry(t){return this.setPositions(t.attributes.position.array),this}fromMesh(t){return this.fromWireframeGeometry(new pr(t.geometry)),this}fromLineSegments(t){let e=t.geometry;return this.setPositions(e.attributes.position.array),this}computeBoundingBox(){this.boundingBox===null&&(this.boundingBox=new _e);let t=this.attributes.instanceStart,e=this.attributes.instanceEnd;t!==void 0&&e!==void 0&&(this.boundingBox.setFromBufferAttribute(t),Md.setFromBufferAttribute(e),this.boundingBox.union(Md))}computeBoundingSphere(){this.boundingSphere===null&&(this.boundingSphere=new an),this.boundingBox===null&&this.computeBoundingBox();let t=this.attributes.instanceStart,e=this.attributes.instanceEnd;if(t!==void 0&&e!==void 0){let n=this.boundingSphere.center;this.boundingBox.getCenter(n);let s=0;for(let r=0,a=t.count;r<a;r++)sl.fromBufferAttribute(t,r),s=Math.max(s,n.distanceToSquared(sl)),sl.fromBufferAttribute(e,r),s=Math.max(s,n.distanceToSquared(sl));this.boundingSphere.radius=Math.sqrt(s),isNaN(this.boundingSphere.radius)&&console.error("THREE.LineSegmentsGeometry.computeBoundingSphere(): Computed radius is NaN. The instanced position data is likely to have NaN values.",this)}}toJSON(){}};vt.line={worldUnits:{value:1},linewidth:{value:1},resolution:{value:new Ft},dashOffset:{value:0},dashScale:{value:1},dashSize:{value:1},gapSize:{value:1}};nn.line={uniforms:Or.merge([vt.common,vt.fog,vt.line]),vertexShader:`
		#include <common>
		#include <color_pars_vertex>
		#include <fog_pars_vertex>
		#include <logdepthbuf_pars_vertex>
		#include <clipping_planes_pars_vertex>

		uniform float linewidth;
		uniform vec2 resolution;

		attribute vec3 instanceStart;
		attribute vec3 instanceEnd;

		attribute vec3 instanceColorStart;
		attribute vec3 instanceColorEnd;

		#ifdef WORLD_UNITS

			varying vec4 worldPos;
			varying vec3 worldStart;
			varying vec3 worldEnd;

			#ifdef USE_DASH

				varying vec2 vUv;

			#endif

		#else

			varying vec2 vUv;

		#endif

		#ifdef USE_DASH

			uniform float dashScale;
			attribute float instanceDistanceStart;
			attribute float instanceDistanceEnd;
			varying float vLineDistance;

		#endif

		float trimSegmentAlpha( const in vec4 start, const in vec4 end ) {

			// compute the interpolation factor needed to trim the segment so it terminates
			// between the camera plane and the near plane

			// conservative estimate of the near plane
			float a = projectionMatrix[ 2 ][ 2 ]; // 3nd entry in 3th column
			float b = projectionMatrix[ 3 ][ 2 ]; // 3nd entry in 4th column

			// we need different nearEstimate formula for reversed and default depth buffer
			// a is positive with a reversed depth buffer so it can be used for controlling the code flow
			float nearEstimate = ( a > 0.0 ) ? ( - b / ( a + 1.0 ) ) : ( - 0.5 * b / a );

			return ( nearEstimate - start.z ) / ( end.z - start.z );

		}

		void main() {

			#ifdef USE_COLOR

				vColor.xyz = ( position.y < 0.5 ) ? instanceColorStart : instanceColorEnd;

			#endif

			float aspect = resolution.x / resolution.y;

			// camera space
			vec4 start = modelViewMatrix * vec4( instanceStart, 1.0 );
			vec4 end = modelViewMatrix * vec4( instanceEnd, 1.0 );

			#ifdef USE_DASH

				float lineDistanceStart = dashScale * instanceDistanceStart;
				float lineDistanceEnd = dashScale * instanceDistanceEnd;

			#endif

			#ifdef WORLD_UNITS

				worldStart = start.xyz;
				worldEnd = end.xyz;

			#else

				vUv = uv;

			#endif

			// special case for perspective projection, and segments that terminate either in, or behind, the camera plane
			// clearly the gpu firmware has a way of addressing this issue when projecting into ndc space
			// but we need to perform ndc-space calculations in the shader, so we must address this issue directly
			// perhaps there is a more elegant solution -- WestLangley

			bool perspective = ( projectionMatrix[ 2 ][ 3 ] == - 1.0 ); // 4th entry in the 3rd column

			if ( perspective ) {

				if ( start.z < 0.0 && end.z >= 0.0 ) {

					float alpha = trimSegmentAlpha( start, end );
					end.xyz = mix( start.xyz, end.xyz, alpha );

					#ifdef USE_DASH

						lineDistanceEnd = mix( lineDistanceStart, lineDistanceEnd, alpha );

					#endif

				} else if ( end.z < 0.0 && start.z >= 0.0 ) {

					float alpha = trimSegmentAlpha( end, start );
					start.xyz = mix( end.xyz, start.xyz, alpha );

					#ifdef USE_DASH

						lineDistanceStart = mix( lineDistanceEnd, lineDistanceStart, alpha );

					#endif

				}

			}

			#ifdef USE_DASH

				vLineDistance = ( position.y < 0.5 ) ? lineDistanceStart : lineDistanceEnd;
				vUv = uv;

			#endif

			// clip space
			vec4 clipStart = projectionMatrix * start;
			vec4 clipEnd = projectionMatrix * end;

			// ndc space
			vec3 ndcStart = clipStart.xyz / clipStart.w;
			vec3 ndcEnd = clipEnd.xyz / clipEnd.w;

			// direction
			vec2 dir = ndcEnd.xy - ndcStart.xy;

			// account for clip-space aspect ratio
			dir.x *= aspect;
			dir = normalize( dir );

			#ifdef WORLD_UNITS

				vec3 worldDir = normalize( end.xyz - start.xyz );
				vec3 tmpFwd = perspective ? normalize( mix( start.xyz, end.xyz, 0.5 ) ) : vec3( 0.0, 0.0, - 1.0 );
				vec3 worldUp = normalize( cross( worldDir, tmpFwd ) );
				vec3 worldFwd = cross( worldDir, worldUp );
				worldPos = position.y < 0.5 ? start: end;

				// height offset
				float hw = linewidth * 0.5;
				worldPos.xyz += position.x < 0.0 ? hw * worldUp : - hw * worldUp;

				// don't extend the line if we're rendering dashes because we
				// won't be rendering the endcaps
				#ifndef USE_DASH

					// cap extension
					worldPos.xyz += position.y < 0.5 ? - hw * worldDir : hw * worldDir;

					// add width to the box
					worldPos.xyz += worldFwd * hw;

					// endcaps
					if ( position.y > 1.0 || position.y < 0.0 ) {

						worldPos.xyz -= worldFwd * 2.0 * hw;

					}

				#endif

				// project the worldpos
				vec4 clip = projectionMatrix * worldPos;

				// shift the depth of the projected points so the line
				// segments overlap neatly
				vec3 clipPose = ( position.y < 0.5 ) ? ndcStart : ndcEnd;

				// only shift the depth of vertices in front of the camera (#35137)
				if ( clip.w > 0.0 ) clip.z = clipPose.z * clip.w;

			#else

				vec2 offset = vec2( dir.y, - dir.x );
				// undo aspect ratio adjustment
				dir.x /= aspect;
				offset.x /= aspect;

				// sign flip
				if ( position.x < 0.0 ) offset *= - 1.0;

				// endcaps
				if ( position.y < 0.0 ) {

					offset += - dir;

				} else if ( position.y > 1.0 ) {

					offset += dir;

				}

				// adjust for linewidth
				offset *= linewidth;

				// adjust for clip-space to screen-space conversion // maybe resolution should be based on viewport ...
				offset /= resolution.y;

				// select end
				vec4 clip = ( position.y < 0.5 ) ? clipStart : clipEnd;

				// back to clip space
				offset *= clip.w;

				clip.xy += offset;

			#endif

			gl_Position = clip;

			vec4 mvPosition = ( position.y < 0.5 ) ? start : end; // this is an approximation

			#include <logdepthbuf_vertex>
			#include <clipping_planes_vertex>
			#include <fog_vertex>

		}
		`,fragmentShader:`
		uniform vec3 diffuse;
		uniform float opacity;
		uniform float linewidth;

		#ifdef USE_DASH

			uniform float dashOffset;
			uniform float dashSize;
			uniform float gapSize;

		#endif

		varying float vLineDistance;

		#ifdef WORLD_UNITS

			varying vec4 worldPos;
			varying vec3 worldStart;
			varying vec3 worldEnd;

			#ifdef USE_DASH

				varying vec2 vUv;

			#endif

		#else

			varying vec2 vUv;

		#endif

		#include <common>
		#include <color_pars_fragment>
		#include <fog_pars_fragment>
		#include <logdepthbuf_pars_fragment>
		#include <clipping_planes_pars_fragment>

		vec2 closestLineToLine(vec3 p1, vec3 p2, vec3 p3, vec3 p4) {

			float mua;
			float mub;

			vec3 p13 = p1 - p3;
			vec3 p43 = p4 - p3;

			vec3 p21 = p2 - p1;

			float d1343 = dot( p13, p43 );
			float d4321 = dot( p43, p21 );
			float d1321 = dot( p13, p21 );
			float d4343 = dot( p43, p43 );
			float d2121 = dot( p21, p21 );

			float denom = d2121 * d4343 - d4321 * d4321;

			float numer = d1343 * d4321 - d1321 * d4343;

			mua = numer / denom;
			mua = clamp( mua, 0.0, 1.0 );
			mub = ( d1343 + d4321 * ( mua ) ) / d4343;
			mub = clamp( mub, 0.0, 1.0 );

			return vec2( mua, mub );

		}

		void main() {

			float alpha = opacity;
			vec4 diffuseColor = vec4( diffuse, alpha );

			#include <clipping_planes_fragment>

			#ifdef USE_DASH

				if ( vUv.y < - 1.0 || vUv.y > 1.0 ) discard; // discard endcaps

				if ( mod( vLineDistance + dashOffset, dashSize + gapSize ) > dashSize ) discard; // todo - FIX

			#endif

			#ifdef WORLD_UNITS

				float len;

				if ( isOrthographic ) {

					// View rays are parallel to the z axis so the distance reduces to camera-space XY
					vec2 lineDir = worldEnd.xy - worldStart.xy;
					float t = clamp( dot( worldPos.xy - worldStart.xy, lineDir ) / dot( lineDir, lineDir ), 0.0, 1.0 );
					len = length( worldStart.xy + lineDir * t - worldPos.xy );

				} else {

					// Find the closest points on the view ray and the line segment
					vec3 rayEnd = normalize( worldPos.xyz ) * 1e5;
					vec3 lineDir = worldEnd - worldStart;
					vec2 params = closestLineToLine( worldStart, worldEnd, vec3( 0.0, 0.0, 0.0 ), rayEnd );

					vec3 p1 = worldStart + lineDir * params.x;
					vec3 p2 = rayEnd * params.y;
					vec3 delta = p1 - p2;
					len = length( delta );

				}

				float norm = len / linewidth;

				#ifndef USE_DASH

					#ifdef USE_ALPHA_TO_COVERAGE

						float dnorm = fwidth( norm );
						alpha = 1.0 - smoothstep( 0.5 - dnorm, 0.5 + dnorm, norm );

					#else

						if ( norm > 0.5 ) {

							discard;

						}

					#endif

				#endif

			#else

				#ifdef USE_ALPHA_TO_COVERAGE

					// artifacts appear on some hardware if a derivative is taken within a conditional
					float a = vUv.x;
					float b = ( vUv.y > 0.0 ) ? vUv.y - 1.0 : vUv.y + 1.0;
					float len2 = a * a + b * b;
					float dlen = fwidth( len2 );

					if ( abs( vUv.y ) > 1.0 ) {

						alpha = 1.0 - smoothstep( 1.0 - dlen, 1.0 + dlen, len2 );

					}

				#else

					if ( abs( vUv.y ) > 1.0 ) {

						float a = vUv.x;
						float b = ( vUv.y > 0.0 ) ? vUv.y - 1.0 : vUv.y + 1.0;
						float len2 = a * a + b * b;

						if ( len2 > 1.0 ) discard;

					}

				#endif

			#endif

			#include <logdepthbuf_fragment>
			#include <color_fragment>

			gl_FragColor = vec4( diffuseColor.rgb, alpha );

			#include <tonemapping_fragment>
			#include <colorspace_fragment>
			#include <fog_fragment>
			#include <premultiplied_alpha_fragment>

		}
		`};var Bs=class extends vn{constructor(t){super({type:"LineMaterial",uniforms:Or.clone(nn.line.uniforms),vertexShader:nn.line.vertexShader,fragmentShader:nn.line.fragmentShader,clipping:!0}),this.isLineMaterial=!0,this.setValues(t)}get color(){return this.uniforms.diffuse.value}set color(t){this.uniforms.diffuse.value=t}get worldUnits(){return"WORLD_UNITS"in this.defines}set worldUnits(t){t===!0!==this.worldUnits&&(this.needsUpdate=!0),t===!0?this.defines.WORLD_UNITS="":delete this.defines.WORLD_UNITS}get linewidth(){return this.uniforms.linewidth.value}set linewidth(t){this.uniforms.linewidth&&(this.uniforms.linewidth.value=t)}get dashed(){return"USE_DASH"in this.defines}set dashed(t){t===!0!==this.dashed&&(this.needsUpdate=!0),t===!0?this.defines.USE_DASH="":delete this.defines.USE_DASH}get dashScale(){return this.uniforms.dashScale.value}set dashScale(t){this.uniforms.dashScale.value=t}get dashSize(){return this.uniforms.dashSize.value}set dashSize(t){this.uniforms.dashSize.value=t}get dashOffset(){return this.uniforms.dashOffset.value}set dashOffset(t){this.uniforms.dashOffset.value=t}get gapSize(){return this.uniforms.gapSize.value}set gapSize(t){this.uniforms.gapSize.value=t}get opacity(){return this.uniforms.opacity.value}set opacity(t){this.uniforms&&(this.uniforms.opacity.value=t)}get resolution(){return this.uniforms.resolution.value}set resolution(t){this.uniforms.resolution.value.copy(t)}get alphaToCoverage(){return"USE_ALPHA_TO_COVERAGE"in this.defines}set alphaToCoverage(t){this.defines&&(t===!0!==this.alphaToCoverage&&(this.needsUpdate=!0),t===!0?this.defines.USE_ALPHA_TO_COVERAGE="":delete this.defines.USE_ALPHA_TO_COVERAGE)}};var Gc=new re,wd=new O,Ed=new O,He=new re,Ge=new re,Gn=new re,Wc=new O,$c=new Jt,We=new wr,Ad=new O,rl=new _e,al=new an,Wn=new re,$n,Yi;function Td(i,t,e){return Wn.set(0,0,-t,1).applyMatrix4(i.projectionMatrix),Wn.multiplyScalar(1/Wn.w),Wn.x=Yi/e.width,Wn.y=Yi/e.height,Wn.applyMatrix4(i.projectionMatrixInverse),Wn.multiplyScalar(1/Wn.w),Math.abs(Math.max(Wn.x,Wn.y))}function Wx(i,t){let e=i.matrixWorld,n=i.geometry,s=n.attributes.instanceStart,r=n.attributes.instanceEnd,a=Math.min(n.instanceCount,s.count);for(let o=0,l=a;o<l;o++){We.start.fromBufferAttribute(s,o),We.end.fromBufferAttribute(r,o),We.applyMatrix4(e);let c=new O,h=new O;$n.distanceSqToSegment(We.start,We.end,h,c),h.distanceTo(c)<Yi*.5&&t.push({point:h,pointOnLine:c,distance:$n.origin.distanceTo(h),object:i,face:null,faceIndex:o,uv:null,uv1:null})}}function $x(i,t,e){let n=t.projectionMatrix,r=i.material.resolution,a=i.matrixWorld,o=i.geometry,l=o.attributes.instanceStart,c=o.attributes.instanceEnd,h=Math.min(o.instanceCount,l.count),d=-t.near;$n.at(1,Gn),Gn.w=1,Gn.applyMatrix4(t.matrixWorldInverse),Gn.applyMatrix4(n),Gn.multiplyScalar(1/Gn.w),Gn.x*=r.x/2,Gn.y*=r.y/2,Gn.z=0,Wc.copy(Gn),$c.multiplyMatrices(t.matrixWorldInverse,a);for(let u=0,m=h;u<m;u++){if(He.fromBufferAttribute(l,u),Ge.fromBufferAttribute(c,u),He.w=1,Ge.w=1,He.applyMatrix4($c),Ge.applyMatrix4($c),He.z>d&&Ge.z>d)continue;if(He.z>d){let w=He.z-Ge.z,M=(He.z-d)/w;He.lerp(Ge,M)}else if(Ge.z>d){let w=Ge.z-He.z,M=(Ge.z-d)/w;Ge.lerp(He,M)}He.applyMatrix4(n),Ge.applyMatrix4(n),He.multiplyScalar(1/He.w),Ge.multiplyScalar(1/Ge.w),He.x*=r.x/2,He.y*=r.y/2,Ge.x*=r.x/2,Ge.y*=r.y/2,We.start.copy(He),We.start.z=0,We.end.copy(Ge),We.end.z=0;let x=We.closestPointToPointParameter(Wc,!0);We.at(x,Ad);let f=je.lerp(He.z,Ge.z,x),_=f>=-1&&f<=1,y=Wc.distanceTo(Ad)<Yi*.5;if(_&&y){We.start.fromBufferAttribute(l,u),We.end.fromBufferAttribute(c,u),We.start.applyMatrix4(a),We.end.applyMatrix4(a);let w=new O,M=new O;$n.distanceSqToSegment(We.start,We.end,M,w),e.push({point:M,pointOnLine:w,distance:$n.origin.distanceTo(M),object:i,face:null,faceIndex:u,uv:null,uv1:null})}}}var ol=class extends xe{constructor(t=new Os,e=new Bs({color:Math.random()*16777215})){super(t,e),this.isLineSegments2=!0,this.type="LineSegments2"}computeLineDistances(){let t=this.geometry,e=t.attributes.instanceStart,n=t.attributes.instanceEnd,s=new Float32Array(2*e.count);for(let a=0,o=0,l=e.count;a<l;a++,o+=2)wd.fromBufferAttribute(e,a),Ed.fromBufferAttribute(n,a),s[o]=o===0?0:s[o-1],s[o+1]=s[o]+wd.distanceTo(Ed);let r=new Mi(s,2,1);return t.setAttribute("instanceDistanceStart",new Pn(r,1,0)),t.setAttribute("instanceDistanceEnd",new Pn(r,1,1)),this}raycast(t,e){let n=this.material.worldUnits,s=t.camera;if(s===null&&!n&&console.error('LineSegments2: "Raycaster.camera" needs to be set in order to raycast against LineSegments2 while worldUnits is set to false.'),n===!1&&(this.material.resolution.x===0||this.material.resolution.y===0))return;let r=t.params.Line2!==void 0&&t.params.Line2.threshold||0;$n=t.ray;let a=this.matrixWorld,o=this.geometry,l=this.material;Yi=l.linewidth+r,o.boundingSphere===null&&o.computeBoundingSphere(),al.copy(o.boundingSphere).applyMatrix4(a);let c;if(n)c=Yi*.5;else{let d=Math.max(s.near,al.distanceToPoint($n.origin));c=Td(s,d,l.resolution)}if(al.radius+=c,$n.intersectsSphere(al)===!1)return;o.boundingBox===null&&o.computeBoundingBox(),rl.copy(o.boundingBox).applyMatrix4(a);let h;if(n)h=Yi*.5;else{let d=Math.max(s.near,rl.distanceToPoint($n.origin));h=Td(s,d,l.resolution)}rl.expandByScalar(h),$n.intersectsBox(rl)!==!1&&(n?Wx(this,e):$x(this,s,e))}onBeforeRender(t){let e=this.material.uniforms;e&&e.resolution&&(t.getViewport(Gc),this.material.uniforms.resolution.value.set(Gc.z,Gc.w))}};var Cd=[2,3],Xc=class extends Error{constructor(t){super(t),this.name="SceneFileError"}},yt=i=>{throw new Xc(i)},Xx=1179937895;function Id(i,t={}){let e=i instanceof Uint8Array?i:new Uint8Array(i),n=typeof t=="string"?t:t?.name;return n&&/\.stl$/i.test(String(n).split(/[?#]/)[0])?Pd(e,Rd(n,"stl")):e.length>=4&&new DataView(e.buffer,e.byteOffset,4).getUint32(0,!0)===Xx?Kx(e):qx(e)?Pd(e,Rd(n,"stl")):Yx(e)}function Rd(i,t){return i&&(String(i).split(/[?#]/)[0].split(/[/\\]/).pop()||"").replace(/\.[^.]+$/,"")||t}function qx(i){if(i.length>=4){let n=new DataView(i.buffer,i.byteOffset,i.byteLength).getUint32(0,!0);if(n>=2&&4+n<=i.length&&i[4]===123)return!1}if(i.length>=84){let e=new DataView(i.buffer,i.byteOffset,i.byteLength).getUint32(80,!0);if(e>0&&84+e*50===i.length)return!0}let t=0;for(;t<i.length&&(i[t]===32||i[t]===9||i[t]===10||i[t]===13);)t++;return t+5<=i.length&&i[t]===115&&i[t+1]===111&&i[t+2]===108&&i[t+3]===105&&i[t+4]===100&&(t+5===i.length||i[t+5]===32||i[t+5]===9||i[t+5]===10||i[t+5]===13)}function Yx(i){i.length<4&&yt(`truncated header: the file is ${i.length} bytes, too short for the 4-byte header length`);let e=new DataView(i.buffer,i.byteOffset,i.byteLength).getUint32(0,!0);4+e>i.length&&yt(`truncated header: the header length says ${e} bytes but only ${i.length-4} follow it`);let n;try{n=JSON.parse(new TextDecoder("utf-8",{fatal:!0}).decode(i.subarray(4,4+e)))}catch(h){yt(`the header is not JSON: ${h.message}`)}(!n||typeof n!="object"||Array.isArray(n))&&yt("the header is not a JSON object"),Cd.includes(n.v)||yt(`unsupported scene file version ${JSON.stringify(n.v)}; this viewer reads versions ${Cd.join(" and ")}`),Array.isArray(n.meshes)||yt("the header has no `meshes` list"),n.meshes.length||yt("the file holds no solids");let s=i.byteOffset+4+e,r=i.length-4-e,a=i.buffer,o=s;s%4&&(a=i.slice(4+e).buffer,o=0);let l=n.meshes.map((h,d)=>{(!h||typeof h!="object")&&yt(`solid ${d}: entry is not an object`);let u=typeof h.name=="string"&&h.name?h.name:yt(`solid ${d}: has no name`),m=(y,w,M)=>{let A=h[y];if(A==null)return M&&yt(`solid '${u}': has no \`${y}\` array`),null;(!Array.isArray(A)||A.length!==2||!A.every(Number.isSafeInteger)||A[0]<0||A[1]<0)&&yt(`solid '${u}': \`${y}\` is not [byte offset, count]`);let[C,v]=A;return C%4&&yt(`solid '${u}': \`${y}\` starts at byte ${C}, which is not a multiple of 4`),C+v*4>r&&yt(`solid '${u}': \`${y}\` array runs past the end of the file (needs bytes ${C}..${C+v*4} of ${r})`),new w(a,o+C,v)},p=m("pos",Float32Array,!0),x=m("nrm",Float32Array,!1),f=m("idx",Uint32Array,!0),_=m("fac",Uint32Array,!1);return qc({name:u,...Dd(Ld(h.color,u),m("col",Float32Array,!1),3,u),positions:p,normals:x,indices:f,faces:_||new Uint32Array(0),faceSources:h.face_sources??null,features:h.features??[]})}),c={};for(let[h,d]of Object.entries(n))h!=="meshes"&&(c[h]=d);return{format:"flat",version:n.v,units:"mm",up:"z",solids:l,meta:c}}function Ld(i,t){return i==null?null:((!Array.isArray(i)||i.length<3||!i.slice(0,3).every(Number.isFinite))&&yt(`solid '${t}': \`color\` is not three numbers`),[i[0],i[1],i[2]])}function Dd(i,t,e,n){if(!t)return{color:i,colors:null};t.length%e&&yt(`solid '${n}': vertex colours are not ${e} numbers a vertex`);let s=new Float32Array(t.length/e*3);for(let o=0;o<s.length/3;o++)for(let l=0;l<3;l++)s[o*3+l]=t[o*e+l];if(!s.every((o,l)=>o===s[l%3])||s.length===0)return{color:i,colors:s};let a=i||[1,1,1];return{color:[0,1,2].map(o=>a[o]*s[o]),colors:null}}function qc(i){let{name:t,positions:e,normals:n,indices:s,faces:r}=i;e.length%3&&yt(`solid '${t}': position count ${e.length} is not a multiple of 3`);let a=e.length/3;n&&n.length!==e.length&&yt(`solid '${t}': ${n.length/3} normals for ${a} positions`),i.colors&&i.colors.length!==e.length&&yt(`solid '${t}': ${i.colors.length/3} vertex colours for ${a} positions`),s.length%3&&yt(`solid '${t}': index count ${s.length} is not a multiple of 3`);for(let l=0;l<s.length;l++)s[l]>=a&&yt(`solid '${t}': index ${s[l]} at ${l} points past its ${a} vertices`);for(let l=0;l<e.length;l++)Number.isFinite(e[l])||yt(`solid '${t}': position ${Math.floor(l/3)} is not a finite number`);let o=s.length/3;r.length%2&&yt(`solid '${t}': face ranges hold an odd count ${r.length}`);for(let l=0;l<r.length;l+=2){let c=r[l],h=r[l+1];c>h&&yt(`solid '${t}': face ${l/2} runs backwards (${c}..${h})`),h>=o&&yt(`solid '${t}': face ${l/2} ends at triangle ${h} of ${o}`),l&&r[l-1]>=c&&yt(`solid '${t}': face ${l/2} overlaps or precedes the face before it`)}return i.faceSources!==null&&(Array.isArray(i.faceSources)||yt(`solid '${t}': \`face_sources\` is not a list`),i.faceSources.length!==r.length/2&&yt(`solid '${t}': \`face_sources\` has ${i.faceSources.length} entries for ${r.length/2} faces`),i.faceSources.forEach((l,c)=>{Array.isArray(l)||yt(`solid '${t}': \`face_sources\` entry ${c} is not a list`)})),Array.isArray(i.features)||yt(`solid '${t}': \`features\` is not a list`),i.features.forEach((l,c)=>Zx(l,c,t,o)),i}function Zx(i,t,e,n){let s=`solid '${e}': feature ${t}`;(!i||typeof i!="object")&&yt(`${s} is not an object`),(typeof i.id!="string"||!i.id)&&yt(`${s} has no \`id\``),(!Array.isArray(i.triangles)||!i.triangles.length)&&yt(`${s} ('${i.id}') has no triangle ranges`),i.triangles.forEach((r,a)=>{(!Array.isArray(r)||r.length!==2||!r.every(Number.isSafeInteger)||r[0]<0||r[0]>r[1]||r[1]>=n||a&&i.triangles[a-1][1]>=r[0])&&yt(`${s} ('${i.id}') has a bad triangle range at ${a}`)})}var Jx={5120:Int8Array,5121:Uint8Array,5122:Int16Array,5123:Uint16Array,5125:Uint32Array,5126:Float32Array},jx={SCALAR:1,VEC2:2,VEC3:3,VEC4:4,MAT4:16};function Kx(i){i.length<20&&yt(`truncated GLB: ${i.length} bytes, shorter than its 12-byte header and first chunk header`);let t=new DataView(i.buffer,i.byteOffset,i.byteLength),e=t.getUint32(4,!0);e!==2&&yt(`unsupported GLB version ${e}; this viewer reads glTF 2`);let n=t.getUint32(8,!0);n>i.length&&yt(`truncated GLB: the header says ${n} bytes but the file is ${i.length}`);let s=null,r=null;for(let m=12;m<n;){m+8>n&&yt("truncated GLB: a chunk header runs past the end of the file");let p=t.getUint32(m,!0),x=t.getUint32(m+4,!0);m+8+p>n&&yt("truncated GLB: a chunk runs past the end of the file");let f=i.subarray(m+8,m+8+p);x===1313821514&&!s?s=f:x===5130562&&!r&&(r=f),m+=8+p}s||yt("the GLB has no JSON chunk");let a;try{a=JSON.parse(new TextDecoder("utf-8",{fatal:!0}).decode(s))}catch(m){yt(`the GLB's JSON chunk is not JSON: ${m.message}`)}a.extensionsRequired?.length&&yt(`the GLB requires extensions this viewer does not read: ${a.extensionsRequired.join(", ")}`);let o=a.asset?.extras?.bomcad??null;(a.buffers||[]).forEach((m,p)=>{m.uri!==void 0&&yt(`GLB buffer ${p} points to an outside file (${String(m.uri).slice(0,40)}); only the embedded buffer is read`),p>0&&yt(`GLB buffer ${p}: only one embedded buffer is read`),(!r||r.length<m.byteLength)&&yt("truncated GLB: the binary chunk is shorter than its buffer")});let l=(m,p)=>{let x=a.accessors?.[m];x||yt(`${p}: accessor ${m} does not exist`),x.sparse&&yt(`${p}: sparse accessors are not read`);let f=Jx[x.componentType],_=jx[x.type];(!f||!_)&&yt(`${p}: accessor ${m} has an unknown component type or shape`);let y=new f(x.count*_);if(x.bufferView===void 0)return{array:y,acc:x};let w=a.bufferViews?.[x.bufferView];(!w||w.buffer!==0)&&yt(`${p}: buffer view ${x.bufferView} does not exist`);let M=f.BYTES_PER_ELEMENT,A=w.byteStride||M*_,C=(w.byteOffset||0)+(x.byteOffset||0),v=C+(x.count?A*(x.count-1)+M*_:0);(v>(w.byteOffset||0)+w.byteLength||v>r.length)&&yt(`${p}: accessor ${m} runs past its buffer`);let b=new DataView(r.buffer,r.byteOffset,r.byteLength),D={1:E=>f===Int8Array?b.getInt8(E):b.getUint8(E),2:E=>f===Int16Array?b.getInt16(E,!0):b.getUint16(E,!0),4:E=>f===Float32Array?b.getFloat32(E,!0):b.getUint32(E,!0)}[M];for(let E=0;E<x.count;E++)for(let P=0;P<_;P++)y[E*_+P]=D(C+E*A+P*M);return x.normalized&&yt(`${p}: normalized accessors are not read`),{array:y,acc:x}},c=a.scene??0,h=a.scenes?.[c];h||yt("the GLB has no scene");let d=[],u=(m,p,x)=>{x>64&&yt("the GLB's node tree is deeper than 64 levels");let f=a.nodes?.[m];f||yt(`GLB node ${m} does not exist`);let _=Ud(p,ev(f));if(f.mesh!==void 0){let y=a.meshes?.[f.mesh];y||yt(`GLB node ${m}: mesh ${f.mesh} does not exist`);let w=f.name||y.name||`mesh-${f.mesh}`;y.primitives.forEach((M,A)=>{let C=y.primitives.length>1?`${w}/${A}`:w;d.push(tv(M,C,_,l,a))})}for(let y of f.children||[])u(y,_,x+1)};for(let m of h.nodes||[])u(m,Nd,0);return d.length||yt("the GLB holds no meshes"),{format:"glb",version:o?.version??null,units:"mm",up:"z",solids:d,meta:o?{bomcad:o}:{}}}var Qx=[1e3,0,0,0,0,0,1e3,0,0,-1e3,0,0,0,0,0,1],Nd=[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1];function tv(i,t,e,n,s){i.mode!==void 0&&i.mode!==4&&yt(`GLB solid '${t}': primitive mode ${i.mode} is not triangles`),i.extensions&&Object.keys(i.extensions).length&&yt(`GLB solid '${t}': primitive extension ${Object.keys(i.extensions).join(", ")} is not read`),i.attributes?.POSITION===void 0&&yt(`GLB solid '${t}': no POSITION attribute`);let r=n(i.attributes.POSITION,`GLB solid '${t}' positions`);(r.acc.type!=="VEC3"||r.acc.componentType!==5126)&&yt(`GLB solid '${t}': positions are not float triples`);let a=null;if(i.attributes.NORMAL!==void 0){let x=n(i.attributes.NORMAL,`GLB solid '${t}' normals`);(x.acc.type!=="VEC3"||x.acc.componentType!==5126)&&yt(`GLB solid '${t}': normals are not float triples`),a=x.array}let o;if(i.indices!==void 0){let x=n(i.indices,`GLB solid '${t}' indices`);(x.acc.type!=="SCALAR"||![5121,5123,5125].includes(x.acc.componentType))&&yt(`GLB solid '${t}': indices are not unsigned integers`),o=Uint32Array.from(x.array)}else o=new Uint32Array(r.array.length/3).map((x,f)=>f);let l=Ud(Qx,e),c=r.array;if(!l.every((x,f)=>Math.abs(x-Nd[f])<1e-9)&&(c=nv(c,l),a&&(a=iv(a,l)),sv(l)<0))for(let x=0;x<o.length;x+=3)[o[x+1],o[x+2]]=[o[x+2],o[x+1]];let h=i.extras?.bomcad??null,d=new Uint32Array(0);if(h?.faces!==void 0){let x=h.faces;Array.isArray(x)||yt(`GLB solid '${t}': \`faces\` is not a list`);let f=x.length&&Array.isArray(x[0])?x.flat():x;f.every(_=>Number.isSafeInteger(_)&&_>=0)||yt(`GLB solid '${t}': \`faces\` holds something other than triangle numbers`),d=Uint32Array.from(f)}let u=null;if(i.material!==void 0){let x=s.materials?.[i.material];x||yt(`GLB solid '${t}': material ${i.material} does not exist`);let f=x.pbrMetallicRoughness?.baseColorFactor;f&&(u=Ld(f,t))}let m=s.accessors?.[i.attributes.COLOR_0],p=m&&m.componentType===5126&&!m.normalized?n(i.attributes.COLOR_0,`GLB solid '${t}' colours`).array:null;return qc({name:t,...Dd(u,p,m?.type==="VEC4"?4:3,t),positions:c,normals:a,indices:o,faces:d,faceSources:h?.face_sources??null,features:h?.features??[]})}function ev(i){if(i.matrix)return(i.matrix.length!==16||!i.matrix.every(Number.isFinite))&&yt(`GLB node '${i.name??""}': matrix is not 16 numbers`),i.matrix.slice();let[t,e,n]=i.translation||[0,0,0],[s,r,a,o]=i.rotation||[0,0,0,1],[l,c,h]=i.scale||[1,1,1];return[(1-2*(r*r+a*a))*l,2*(s*r+a*o)*l,2*(s*a-r*o)*l,0,2*(s*r-a*o)*c,(1-2*(s*s+a*a))*c,2*(r*a+s*o)*c,0,2*(s*a+r*o)*h,2*(r*a-s*o)*h,(1-2*(s*s+r*r))*h,0,t,e,n,1]}function Ud(i,t){let e=new Array(16);for(let n=0;n<4;n++)for(let s=0;s<4;s++){let r=0;for(let a=0;a<4;a++)r+=i[a*4+s]*t[n*4+a];e[n*4+s]=r}return e}function nv(i,t){let e=new Float32Array(i.length);for(let n=0;n<i.length;n+=3){let s=i[n],r=i[n+1],a=i[n+2];e[n]=t[0]*s+t[4]*r+t[8]*a+t[12],e[n+1]=t[1]*s+t[5]*r+t[9]*a+t[13],e[n+2]=t[2]*s+t[6]*r+t[10]*a+t[14]}return e}function iv(i,t){let e=t[0],n=t[4],s=t[8],r=t[1],a=t[5],o=t[9],l=t[2],c=t[6],h=t[10],d=[a*h-o*c,o*l-r*h,r*c-a*l,s*c-n*h,e*h-s*l,n*l-e*c,n*o-s*a,s*r-e*o,e*a-n*r],u=new Float32Array(i.length);for(let m=0;m<i.length;m+=3){let p=i[m],x=i[m+1],f=i[m+2],_=d[0]*p+d[3]*x+d[6]*f,y=d[1]*p+d[4]*x+d[7]*f,w=d[2]*p+d[5]*x+d[8]*f,M=Math.hypot(_,y,w)||1;u[m]=_/M,u[m+1]=y/M,u[m+2]=w/M}return u}function sv(i){return i[0]*(i[5]*i[10]-i[9]*i[6])-i[4]*(i[1]*i[10]-i[9]*i[2])+i[8]*(i[1]*i[6]-i[5]*i[2])}function Pd(i,t="stl"){let e=i instanceof Uint8Array?i:new Uint8Array(i),n=new DataView(e.buffer,e.byteOffset,e.byteLength),s=e.length>=84?84+50*n.getUint32(80,!0):null,r;s===e.length?r=av(n,(s-84)/50):rv(e)?r=ov(e):yt(s!==null?`binary STL states ${(s-84)/50} triangles (${s} bytes) but the file holds ${e.length} bytes`:"not an STL: shorter than a binary header and not ASCII `solid`"),r.length||yt("the STL holds no triangles");let{positions:a,indices:o}=lv(r);return{format:"stl",version:null,units:"mm",up:"z",solids:[qc({name:t||"stl",color:null,colors:null,positions:a,normals:null,indices:o,faces:new Uint32Array(0),faceSources:null,features:[]})],meta:{}}}function rv(i){let t=0;for(;t<i.length&&(i[t]===32||i[t]===9||i[t]===10||i[t]===13);)t++;return t+5<=i.length&&i[t]===115&&i[t+1]===111&&i[t+2]===108&&i[t+3]===105&&i[t+4]===100}function av(i,t){let e=new Float32Array(t*9),n=0;for(let s=0;s<t;s++){let r=84+s*50+12;for(let a=0;a<9;a++)e[n++]=i.getFloat32(r+a*4,!0)}return e}function ov(i){let t;try{t=new TextDecoder("utf-8",{fatal:!0}).decode(i)}catch{yt("ASCII STL is not UTF-8 text")}let e=[],n=0,s=t.split(/\r?\n/);for(let r=0;r<s.length;r++){let a=r+1,o=s[r].trim();if(!o)continue;let l=o.split(/\s+/),c=l[0];if(!(c==="solid"||c==="endsolid"||c==="facet"||c==="endfacet")){if(c==="outer"){n=0;continue}if(c==="vertex"){l.length!==4&&yt(`line ${a}: vertex has ${l.length-1} numbers`);let h=Number(l[1]),d=Number(l[2]),u=Number(l[3]);(!Number.isFinite(h)||!Number.isFinite(d)||!Number.isFinite(u))&&yt(`line ${a}: vertex is not three numbers`),e.push(h,d,u),n++;continue}if(c==="endloop"){n!==3&&yt(`line ${a}: a facet has ${n} vertices (STL facets have 3)`);continue}yt(`line ${a}: unknown ASCII STL keyword \`${c}\``)}}return e.length%9!==0&&yt("ASCII STL ends inside a facet"),Float32Array.from(e)}function lv(i){let t=i.length/3,e=new Uint32Array(i.buffer,i.byteOffset,i.length),n=new Map,s=[],r=new Uint32Array(t),a=o=>o===2147483648?0:o;for(let o=0;o<t;o++){let l=o*3,c=`${a(e[l])},${a(e[l+1])},${a(e[l+2])}`,h=n.get(c);h===void 0&&(h=s.length/3,n.set(c,h),s.push(i[l],i[l+1],i[l+2])),r[o]=h}return{positions:Float32Array.from(s),indices:r}}function Fd(i){let t=[1/0,1/0,1/0],e=[-1/0,-1/0,-1/0];for(let{positions:n}of i)for(let s=0;s<n.length;s+=3)for(let r=0;r<3;r++){let a=n[s+r];a<t[r]&&(t[r]=a),a>e[r]&&(e[r]=a)}return{min:t,max:e}}function Od(i){return i.reduce((t,e)=>t+e.indices.length/3,0)}async function Bd(i){let t=i instanceof Uint8Array?i:new Uint8Array(i),e=globalThis.crypto?.subtle;if(e)try{return kd(new Uint8Array(await e.digest("SHA-256",t)))}catch{}return hv(t)}var cv=new Uint32Array([1116352408,1899447441,3049323471,3921009573,961987163,1508970993,2453635748,2870763221,3624381080,310598401,607225278,1426881987,1925078388,2162078206,2614888103,3248222580,3835390401,4022224774,264347078,604807628,770255983,1249150122,1555081692,1996064986,2554220882,2821834349,2952996808,3210313671,3336571891,3584528711,113926993,338241895,666307205,773529912,1294757372,1396182291,1695183700,1986661051,2177026350,2456956037,2730485921,2820302411,3259730800,3345764771,3516065817,3600352804,4094571909,275423344,430227734,506948616,659060556,883997877,958139571,1322822218,1537002063,1747873779,1955562222,2024104815,2227730452,2361852424,2428436474,2756734187,3204031479,3329325298]);function hv(i){let t=new Uint32Array([1779033703,3144134277,1013904242,2773480762,1359893119,2600822924,528734635,1541459225]),e=new Uint32Array(64),n=i.length,s=Math.ceil((n+9)/64)*64,r=new Uint8Array(s-Math.floor(n/64)*64);r.set(i.subarray(Math.floor(n/64)*64)),r[n%64]=128;let a=new DataView(r.buffer);a.setUint32(r.length-8,Math.floor(n/536870912),!1),a.setUint32(r.length-4,n*8>>>0,!1);let o=Math.floor(n/64),l=new DataView(i.buffer,i.byteOffset,i.byteLength),c=(u,m)=>{for(let C=0;C<16;C++)e[C]=u.getUint32(m+C*4,!1);for(let C=16;C<64;C++){let v=e[C-15],b=e[C-2],D=(v>>>7|v<<25)^(v>>>18|v<<14)^v>>>3,E=(b>>>17|b<<15)^(b>>>19|b<<13)^b>>>10;e[C]=e[C-16]+D+e[C-7]+E|0}let p=t[0],x=t[1],f=t[2],_=t[3],y=t[4],w=t[5],M=t[6],A=t[7];for(let C=0;C<64;C++){let v=(y>>>6|y<<26)^(y>>>11|y<<21)^(y>>>25|y<<7),b=A+v+(y&w^~y&M)+cv[C]+e[C]|0,E=((p>>>2|p<<30)^(p>>>13|p<<19)^(p>>>22|p<<10))+(p&x^p&f^x&f)|0;A=M,M=w,w=y,y=_+b|0,_=f,f=x,x=p,p=b+E|0}t[0]+=p,t[1]+=x,t[2]+=f,t[3]+=_,t[4]+=y,t[5]+=w,t[6]+=M,t[7]+=A};for(let u=0;u<o;u++)c(l,u*64);for(let u=0;u<r.length;u+=64)c(a,u);let h=new Uint8Array(32),d=new DataView(h.buffer);return t.forEach((u,m)=>d.setUint32(m*4,u,!1)),kd(h)}function kd(i){let t="";for(let e of i)t+=e.toString(16).padStart(2,"0");return t}var $e=(i,t,e)=>({x:i,y:t,z:e}),oi=(i,t)=>$e(i.x+t.x,i.y+t.y,i.z+t.z),sn=(i,t)=>$e(i.x-t.x,i.y-t.y,i.z-t.z),li=(i,t)=>$e(i.x*t,i.y*t,i.z*t),be=(i,t)=>i.x*t.x+i.y*t.y+i.z*t.z,Xn=(i,t)=>$e(i.y*t.z-i.z*t.y,i.z*t.x-i.x*t.z,i.x*t.y-i.y*t.x),uv=i=>Math.hypot(i.x,i.y,i.z),Ii=(i,t)=>Math.hypot(i.x-t.x,i.y-t.y,i.z-t.z),Pi=i=>{let t=uv(i)||1;return $e(i.x/t,i.y/t,i.z/t)},Un=(i,t)=>$e(i[t*3],i[t*3+1],i[t*3+2]);function zd(i,t,e){if(![i,t,e].every(Number.isFinite)||i<=.001||t<=0||e<0)return!1;let n=Math.min(.5,Math.max(.05,.02*i));return e>n?!1:2*Math.asin(Math.min(1,t/(2*i)))*(180/Math.PI)>=2}function dv(i,t,e){if(![i,t,e].every(Number.isFinite)||i<=.001||e<=0||t<0||t>2*i+.5)return!1;let n=2*Math.asin(Math.min(1,t/(2*i))),s=Math.max(.05,.02*e);return Math.abs(e-i*n)<=s||Math.abs(e-i*(2*Math.PI-n))<=s}function fv(i,t,e){let n=sn(t,i),s=sn(e,i),r=Xn(n,s),a=be(r,r);if(a<1e-12)return null;let o=oi(li(Xn(r,n),be(s,s)),li(Xn(s,r),be(n,n))),l=oi(i,li(o,1/(2*a)));return{center:l,radius:Ii(l,i),axis:Pi(r)}}function pv(i){let t=fv(i[0],i[Math.floor(i.length/2)],i[i.length-1]);if(!t)return null;let e=0,n={...i[0]},s={...i[0]};for(let r of i)e=Math.max(e,Math.abs(Ii(r,t.center)-t.radius)),n.x=Math.min(n.x,r.x),n.y=Math.min(n.y,r.y),n.z=Math.min(n.z,r.z),s.x=Math.max(s.x,r.x),s.y=Math.max(s.y,r.y),s.z=Math.max(s.z,r.z);return zd(t.radius,Ii(s,n),e)?{...t,residual:e}:null}function Vd(i){let t=i[0],e=i[i.length-1],n=0;for(let a=1;a<i.length;a++)n+=Ii(i[a],i[a-1]);let s=i.length-1;if(i.length>2&&Ii(t,e)<.001){let a=$e(0,0,0);for(let h=0;h<s;h++)a=oi(a,i[h]);a=li(a,1/s);let o=0;for(let h=0;h<s;h++)o+=Ii(i[h],a);let l=Math.max(1,Math.floor(s/4)),c=Pi(Xn(sn(i[0],a),sn(i[l],a)));return{kind:"circle",points:i,a:t,b:e,length:n,segments:s,center:a,radius:o/s,axis:c}}if(mv(i))return{kind:"straight",points:i,a:t,b:e,length:n,segments:s,dir:Pi(sn(e,t))};let r=pv(i);return r&&dv(r.radius,Ii(t,e),n)?{kind:"arc",points:i,a:t,b:e,length:n,segments:s,center:r.center,radius:r.radius,axis:r.axis,residual:r.residual}:{kind:"curve",points:i,a:t,b:e,length:n,segments:s}}function mv(i,t=.001){let e=i[0],n=i[i.length-1],s=sn(n,e),r=be(s,s);if(!r)return!1;for(let a of i){let o=be(sn(a,e),s)/r;if(Ii(a,oi(e,li(s,o)))>=t)return!1}return!0}function Hd(i,t,e,n,s){let r=Math.max(1,Math.ceil((s-n+1)/300)),a=[];for(let o=n;o<=s;o+=r)a.push(o);return Yc(i,t,e,a)}function Yc(i,t,e,n){let s=new Set,r=[],a=[];for(let d of n)for(let u=0;u<3;u++){let m=e[d*3+u];if(!s.has(m)&&(s.add(m),r.push(Un(i,m)),t)){let p=Un(t,m);be(p,p)>1e-12&&a.push(Pi(p))}}let o=$e(0,0,0);for(let d of r)o=oi(o,d);if(r.length&&(o=li(o,1/r.length)),r.length<3)return{kind:"curved",near:o};if(!a.length){for(let d of n){let u=Un(i,e[d*3]),m=Un(i,e[d*3+1]),p=Un(i,e[d*3+2]),x=Xn(sn(m,u),sn(p,u));be(x,x)>1e-12&&a.push(Pi(x))}if(!a.length)return{kind:"curved",near:o}}let l=$e(0,0,0);for(let d of a)l=oi(l,d);if(be(l,l)>1e-9&&(l=Pi(l),a.every(d=>Math.abs(be(d,l))>=.999))){let d=0;for(let u of r)d=Math.max(d,Math.abs(be(sn(u,o),l)));if(d<.02)return{kind:"plane",n:l,thru:o}}let c=$e(0,0,0),h=a[0];for(let d=1;d<a.length;d++){let u=Xn(h,a[d]);be(u,u)<1e-6||(be(c,c)>0&&be(u,c)<0&&(u=li(u,-1)),c=oi(c,u))}if(be(c,c)>1e-9&&(c=Pi(c),a.every(d=>Math.abs(be(d,c))<=.02))){let d=Pi(Xn(c,Math.abs(c.x)>.9?$e(0,1,0):$e(1,0,0))),u=Xn(c,d),m=r.map(x=>{let f=sn(x,o);return[be(f,d),be(f,u)]}),p=gv(m);if(p){let x=0,f=1/0,_=-1/0,y=1/0,w=-1/0;for(let[M,A]of m)x=Math.max(x,Math.abs(Math.hypot(M-p.cx,A-p.cy)-p.r)),f=Math.min(f,M),_=Math.max(_,M),y=Math.min(y,A),w=Math.max(w,A);if(zd(p.r,Math.hypot(_-f,w-y),x))return{kind:"cylinder",r:p.r,axis:oi(oi(o,li(d,p.cx)),li(u,p.cy)),dir:c}}}return{kind:"curved",near:o}}function Hr(i){let t=e=>[e.x,e.y,e.z];return i.kind==="plane"?{kind:"plane",n:t(i.n),thru:t(i.thru)}:i.kind==="cylinder"?{kind:"cylinder",r:i.r,axis:t(i.axis),dir:t(i.dir)}:{kind:"curved",near:t(i.near)}}function gv(i){let t=0,e=0,n=0,s=0,r=0,a=0,o=0,l=0;for(let[_,y]of i){let w=_*_+y*y;t+=_*_,e+=_*y,n+=y*y,s+=_,r+=y,a+=_*w,o+=y*w,l+=w}let c=i.length,h=_=>_[0]*(_[4]*_[8]-_[5]*_[7])-_[1]*(_[3]*_[8]-_[5]*_[6])+_[2]*(_[3]*_[7]-_[4]*_[6]),d=h([t,e,s,e,n,r,s,r,c]);if(Math.abs(d)<=1e-9)return null;let u=h([a,e,s,o,n,r,l,r,c])/d,m=h([t,a,s,e,o,r,s,l,c])/d,p=h([t,e,a,e,n,o,s,r,l])/d,x=u/2,f=m/2;return{cx:x,cy:f,r:Math.sqrt(Math.max(0,p+x*x+f*f))}}function Zc(i,t){let e=0,n=i.length/2;for(;e<n;){let s=e+n>>>1;if(t<i[s*2])n=s;else if(t>i[s*2+1])e=s+1;else return s}return-1}var _v=.9998476951563913,xv=.05,vv=3,yv=.8660254037844386;function Gd(i,t){let e=c=>Math.sign(c)*Math.round(Math.abs(c)),n=new Map,s=new Uint32Array(i.length/3);for(let c=0;c<s.length;c++){let h=`${e(i[c*3]*1e4)},${e(i[c*3+1]*1e4)},${e(i[c*3+2]*1e4)}`,d=n.get(h);d===void 0&&(d=n.size,n.set(h,d)),s[c]=d}let r=Array.from({length:n.size},()=>[]),a=t.length/3,o=new Uint32Array(a*3),l=[];for(let c=0;c<a;c++){for(let x=0;x<3;x++){let f=s[t[c*3+x]];o[c*3+x]=f;let _=r[f];_[_.length-1]!==c&&_.push(c)}let h=Un(i,t[c*3]),d=Un(i,t[c*3+1]),u=Un(i,t[c*3+2]),m=Xn(sn(d,h),sn(u,h)),p=1/Math.sqrt(be(m,m));l.push(Number.isFinite(p)&&p>0?$e(m.x*p,m.y*p,m.z*p):$e(0,0,0))}return{pos:i,idx:t,corners:o,normals:l,atVertex:r}}function Wd(i,t){let{pos:e,idx:n,corners:s,normals:r,atVertex:a}=i,o=m=>{let p=new Uint8Array(r.length),x=[t],f=[];for(p[t]=1;x.length;){let _=x.pop();f.push(_);for(let y=0;y<3;y++)for(let w of a[s[_*3+y]])!p[w]&&m(_,w)&&(p[w]=1,x.push(w))}return f.sort((_,y)=>_-y)},l=r[t],c=Un(e,n[t*3]),h=m=>{for(let p=0;p<3;p++)if(Math.abs(be(sn(Un(e,n[m*3+p]),c),l))>xv)return!1;return!0},d=o((m,p)=>be(r[p],l)>=_v&&h(p));if(d.length>=vv)return d;let u=o((m,p)=>be(r[m],r[p])>=yv);return u.length>d.length?u:d}function $d(i,t,e,n){let s=Math.max(1,Math.ceil(e.length/300)),r=[];for(let o=0;o<e.length;o+=s)r.push(e[o]);let a=Yc(i,null,t,r);return a.kind==="plane"?{kind:"plane",n:a.n,thru:n}:a.kind==="curved"?{kind:"curved",near:n}:a}function Gr(i){let t=[];for(let e of i){let n=t[t.length-1];n&&n[1]+1===e?n[1]=e:t.push([e,e])}return t}function Xd(i,t){return i.kind==="plane"?"plane":i.kind==="cylinder"?`cylinder \u2300${t(i.r*2)}`:"curved face"}function Yd(i){return 2**Math.ceil(Math.log2(Math.max(1,i*1.5)))}function bv(i){let t=new Uint32Array(i.length/3),e=new Uint32Array(Yd(t.length)),n=e.length-1;return s=>{if(t[s])return t[s];let r=s*3,a=Math.round(i[r]*1e4),o=Math.round(i[r+1]*1e4),l=Math.round(i[r+2]*1e4),c=(Math.imul(a,73856093)^Math.imul(o,19349663)^Math.imul(l,83492791))&n;for(;e[c];){let h=(e[c]-1)*3;if(a===Math.round(i[h]*1e4)&&o===Math.round(i[h+1]*1e4)&&l===Math.round(i[h+2]*1e4))return t[s]=e[c],t[s];c=c+1&n}return e[c]=s+1,t[s]=s+1,t[s]}}function Sv(i,t){let e=bv(i),n=new Uint32Array(Yd(t.length)),s=n.length-1,r=new Int32Array(t.length*4),a=0,o=t.length/3;for(let l=0;l<o;l++){let c=e(t[l*3]),h=e(t[l*3+1]),d=e(t[l*3+2]);if(!(c===h||h===d||c===d))for(let[u,m]of[[c,h],[h,d],[d,c]]){let p=(Math.imul(Math.min(u,m),73856093)^Math.imul(Math.max(u,m),19349663))&s,x=!1;for(;n[p];){let f=(n[p]-1)*4;if(r[f]===u&&r[f+1]===m||r[f]===m&&r[f+1]===u){r[f+3]===-1&&(r[f+3]=l),x=!0;break}p=p+1&s}x||(n[p]=a/4+1,r[a++]=u,r[a++]=m,r[a++]=l,r[a++]=-1)}}return r.subarray(0,a)}function qd(i,t,e){let n=t[e*3]*3,s=t[e*3+1]*3,r=t[e*3+2]*3,a=i[s]-i[n],o=i[s+1]-i[n+1],l=i[s+2]-i[n+2],c=i[r]-i[n],h=i[r+1]-i[n+1],d=i[r+2]-i[n+2],u=o*d-l*h,m=l*c-a*d,p=a*h-o*c,x=Math.hypot(u,m,p)||1;return[u/x,m/x,p/x]}function Mv(i){let t=new Map,e=(a,o,l)=>{let c=t.get(a);c||t.set(a,c=[]),c.push({to:o,i:l})};i.forEach((a,o)=>{e(a.a,a.b,o),e(a.b,a.a,o)});let n=new Uint8Array(i.length),s=[],r=[...t.keys()].filter(a=>t.get(a).length!==2).concat([...t.keys()]);for(let a of r){let o=t.get(a).find(l=>!n[l.i]);for(;o;){let l=a,c=[l];for(;o;){n[o.i]=1,l=o.to,c.push(l);let h=t.get(l);if(h.length!==2)break;o=h.find(d=>!n[d.i])}c.length>=2&&s.push(c),o=t.get(a).find(h=>!n[h.i])}}return s}function Jc(i,t,e){let n=Sv(i,t),s=new Map,r=(x,f,_,y)=>{let w=s.get(x);w||s.set(x,w={pair:y,segs:[]}),w.segs.push({a:f,b:_})};if(e&&e.length){let x=new Int32Array(t.length/3).fill(-1);for(let f=0;f<e.length;f+=2)x.fill(f/2,e[f],e[f+1]+1);for(let f=0;f<n.length;f+=4){let _=n[f+3],y=x[n[f+2]],w=_<0?-1:x[_];if(y===w)continue;let M=Math.min(y,w),A=Math.max(y,w);r(`${M},${A}`,n[f],n[f+1],[M,A])}}else{let x=Math.cos(30*Math.PI/180);for(let f=0;f<n.length;f+=4){let _=n[f+3];if(_>=0){let y=qd(i,t,n[f+2]),w=qd(i,t,_);if(y[0]*w[0]+y[1]*w[1]+y[2]*w[2]>x)continue}r("crease",n[f],n[f+1],[-1,-1])}}let a=[],o=0;for(let{pair:x,segs:f}of s.values())for(let _ of Mv(f))a.push({path:_,pair:x}),o+=_.length;let l=new Float32Array(o*3),c=new Uint32Array((o-a.length)*2),h=new Uint32Array(a.length+1),d=new Int32Array(a.length*2),u=new Float32Array(a.length*6),m=0,p=0;return a.forEach(({path:x,pair:f},_)=>{h[_]=m,d[_*2]=f[0],d[_*2+1]=f[1];let y=[1/0,1/0,1/0,-1/0,-1/0,-1/0];for(let w of x){let M=(w-1)*3;for(let A=0;A<3;A++){let C=i[M+A];l[m*3+A]=C,C<y[A]&&(y[A]=C),C>y[A+3]&&(y[A+3]=C)}m>h[_]&&(c[p++]=m-1,c[p++]=m),m++}u.set(y,_*6)}),h[a.length]=m,{points:l,lines:c,starts:h,pairs:d,boxes:u}}function Zd(i,t){let e=t.length/3,n=new Float32Array(Math.ceil(e/64)*6);for(let s=0;s*64<e;s++){let r=1/0,a=1/0,o=1/0,l=-1/0,c=-1/0,h=-1/0,d=Math.min((s+1)*64,e)*3;for(let u=s*64*3;u<d;u++){let m=t[u]*3,p=i[m],x=i[m+1],f=i[m+2];p<r&&(r=p),x<a&&(a=x),f<o&&(o=f),p>l&&(l=p),x>c&&(c=x),f>h&&(h=f)}n.set([r,a,o,l,c,h],s*6)}return n}function wv(i,t,e,n,s){let r=0,a=s;for(let o=0;o<3;o++){let l=o===0?i.x:o===1?i.y:i.z,c=o===0?t.x:o===1?t.y:t.z,h=(e[n+o]-l)*c,d=(e[n+3+o]-l)*c;if(h>d&&([h,d]=[d,h]),Number.isNaN(h)&&(h=-1/0),Number.isNaN(d)&&(d=1/0),h>r&&(r=h),d<a&&(a=d),r>a)return 1/0}return r}function Jd(i,t,e,n,s,r=1/0){let a={x:1/t.x,y:1/t.y,z:1/t.z},o=null,l=r,c=n.length/3;for(let h=0;h*6<s.length;h++){if(wv(i,a,s,h*6,l)===1/0)continue;let d=Math.min((h+1)*64,c);for(let u=h*64;u<d;u++){let m=n[u*3]*3,p=n[u*3+1]*3,x=n[u*3+2]*3,f=e[p]-e[m],_=e[p+1]-e[m+1],y=e[p+2]-e[m+2],w=e[x]-e[m],M=e[x+1]-e[m+1],A=e[x+2]-e[m+2],C=t.y*A-t.z*M,v=t.z*w-t.x*A,b=t.x*M-t.y*w,D=f*C+_*v+y*b;if(Math.abs(D)<1e-12)continue;let E=1/D,P=i.x-e[m],I=i.y-e[m+1],F=i.z-e[m+2],L=(P*C+I*v+F*b)*E;if(L<0||L>1)continue;let V=I*y-F*_,G=F*f-P*y,H=P*_-I*f,st=(t.x*V+t.y*G+t.z*H)*E;if(st<0||L+st>1)continue;let q=(w*V+M*G+A*H)*E;q>1e-9&&q<l&&(l=q,o={t:q,triangle:u})}}return o}function jc(i,t,e,n,s){let r=null,a=s,o=e.length/3;for(let l=0;l*6<n.length;l++){let c=l*6;if(i.x<n[c]-a||i.y<n[c+1]-a||i.z<n[c+2]-a||i.x>n[c+3]+a||i.y>n[c+4]+a||i.z>n[c+5]+a)continue;let h=Math.min((l+1)*64,o);for(let d=l*64;d<h;d++){let u=Ev(i,t,e[d*3]*3,e[d*3+1]*3,e[d*3+2]*3);u<a&&(a=u,r={distance:u,triangle:d})}}return r}function Ev(i,t,e,n,s){let r=[t[e],t[e+1],t[e+2]],a=[t[n],t[n+1],t[n+2]],o=[t[s],t[s+1],t[s+2]],l=[i.x,i.y,i.z],c=(L,V)=>[L[0]-V[0],L[1]-V[1],L[2]-V[2]],h=(L,V)=>L[0]*V[0]+L[1]*V[1]+L[2]*V[2],d=c(a,r),u=c(o,r),m=c(l,r),p=h(d,m),x=h(u,m),f=L=>Math.hypot(l[0]-L[0],l[1]-L[1],l[2]-L[2]),_=(L,V,G)=>[L[0]+V[0]*G,L[1]+V[1]*G,L[2]+V[2]*G];if(p<=0&&x<=0)return f(r);let y=c(l,a),w=h(d,y),M=h(u,y);if(w>=0&&M<=w)return f(a);let A=p*M-w*x;if(A<=0&&p>=0&&w<=0)return f(_(r,d,p/(p-w)));let C=c(l,o),v=h(d,C),b=h(u,C);if(b>=0&&v<=b)return f(o);let D=v*x-p*b;if(D<=0&&x>=0&&b<=0)return f(_(r,u,x/(x-b)));let E=w*b-v*M;if(E<=0&&M-w>=0&&v-b>=0)return f(_(a,c(o,a),(M-w)/(M-w+(v-b))));let P=1/(E+D+A),I=D*P,F=A*P;return f([r[0]+d[0]*I+u[0]*F,r[1]+d[1]*I+u[1]*F,r[2]+d[2]*I+u[2]*F])}function bn(i){let t=Number(i).toFixed(3);return t==="-0.000"?"0.000":t}function jd(i){let t=Number(i).toFixed(3).replace(/\.?0+$/,"");return t==="-0"&&(t="0"),t}var Sn=i=>Array.isArray(i)?i:[i.x,i.y,i.z];function Ne(i){let[t,e,n]=Sn(i);return`x=${bn(t)} y=${bn(e)} z=${bn(n)}`}var tf={straight:"edge",arc:"edge",curve:"edge",circle:"edge",plane:"face",cylinder:"face",curved:"face",face:"face",click:"click",box:"box",solid:"solid",view:"view",sources:"sources",file:"file"};function Kd(i){return typeof i=="string"&&i?i:"unknown source"}function Av(i){return(i||[]).map(t=>{if(t===null||typeof t!="object")return"unknown provenance";let e=Kd(t.src);t.op&&(e+=` \xB7 ${t.op}`);let n=t.via;return n&&typeof n=="object"&&(e+=` \xB7 via ${n.op?`${n.op} at `:""}${Kd(n.src)}`),e}).join("; ")}function Tv(i){switch(i.kind){case"straight":return`${Ne(i.a)} \u2192 ${Ne(i.b)} \xB7 len ${bn(i.length??Rv(i.a,i.b))} \xB7 straight \xB7 dir ${Ne(i.dir??Pv(i.a,i.b))}`;case"arc":return`${Ne(i.a)} \u2192 ${Ne(i.b)} \xB7 len ${bn(i.length)} \xB7 arc r=${bn(i.r)} \xB7 center ${Ne(i.center)} \xB7 axis ${Ne(i.axis)}`;case"curve":return`${Ne(i.a)} \u2192 ${Ne(i.b)} \xB7 len ${bn(i.length)} \xB7 curve`;case"circle":return`circle \u2300${bn(i.d)} \xB7 center ${Ne(i.center)} \xB7 circumference ${bn(i.circumference??Math.PI*i.d)} \xB7 axis ${Ne(i.axis)}`;case"plane":return`plane \xB7 n ${Ne(i.n)} \xB7 thru ${Ne(i.thru)}`;case"cylinder":return`cylinder \xB7 r=${bn(i.r)} \xB7 axis ${Ne(i.axis)} \xB7 dir ${Ne(i.dir)}`;case"curved":return`curved \xB7 near ${Ne(i.near)}`;case"face":case"click":return Ne(i.point);case"box":return`${Ne(i.lo)} to ${Ne(i.hi)}`;case"solid":return String(i.name);case"view":return`az=${jd(i.az)} el=${jd(i.el)}`;case"sources":return Av(i.records);case"file":return String(i.path);default:throw new Error(`unknown pick kind '${i.kind}'`)}}function Cv(i){let t=i.label||tf[i.kind],e=i.text?` "${String(i.text).replace(/["“”]/g,"'")}"`:"";return`${t}: ${Tv(i)}${e}`}function ef(i){let t=[];i.file&&t.push(`file: ${i.file}`);for(let e of i.picks||[])t.push(Cv(e));return t.join(`
`)}function Rv(i,t){let[e,n,s]=Sn(i),[r,a,o]=Sn(t);return Math.hypot(r-e,a-n,o-s)}function Pv(i,t){let[e,n,s]=Sn(i),[r,a,o]=Sn(t),l=Math.hypot(r-e,a-n,o-s)||1;return[(r-e)/l,(a-n)/l,(o-s)/l]}var Wr=.5,ji=(i,t)=>{let[e,n,s]=Sn(i),[r,a,o]=Sn(t);return Math.hypot(e-r,n-a,s-o)},ll=(i,t)=>{let[e,n,s]=Sn(i),[r,a,o]=Sn(t);return e*r+n*a+s*o},Qd=(i,t)=>{let[e,n,s]=Sn(i),[r,a,o]=Sn(t);return[e-r,n-a,s-o]};function nf(i,t){if(i.kind!==t.kind)return 1/0;if(i.kind==="plane")return(1-Math.abs(ll(i.n,t.n)))*50+Math.abs(ll(Qd(i.thru,t.thru),t.n));if(i.kind==="cylinder"){let e=Qd(i.axis,t.axis),n=ll(e,t.dir),[s,r,a]=Sn(t.dir),o=Math.hypot(e[0]-n*s,e[1]-n*r,e[2]-n*a);return(1-Math.abs(ll(i.dir,t.dir)))*50+Math.abs(i.r-t.r)+o}return i.kind==="curved"?ji(i.near,t.near):1/0}function sf(i,t){if(i.kind==="circle")return t.kind!=="circle"?1/0:ji(i.center,t.center)+Math.abs(i.d-t.d)/2;if(t.kind==="circle"||!i.a||!i.b)return 1/0;let e=Math.min(ji(i.a,t.a)+ji(i.b,t.b),ji(i.a,t.b)+ji(i.b,t.a))/2;if(i.length!=null&&t.length!=null&&(e+=.25*Math.abs(i.length-t.length)),i.kind==="arc"){if(t.kind==="straight")return 1/0;i.r!=null&&t.r!=null&&(e+=.5*Math.abs(i.r-t.r)),i.center&&t.center&&(e+=.5*ji(i.center,t.center))}return e}var Zi="(-?\\d+(?:\\.\\d+)?)",Iv=/x=(-?\d+(?:\.\d+)?)\s+y=(-?\d+(?:\.\d+)?)\s+z=(-?\d+(?:\.\d+)?)/g,Lv=/\s*["“]([^"“”]*)["”]\s*$/;function cl(i){return[...i.matchAll(Iv)].map(t=>[parseFloat(t[1]),parseFloat(t[2]),parseFloat(t[3])])}function qn(i,t){let e=i.indexOf(t);return e<0?null:cl(i.slice(e))[0]??null}function Ji(i,t){let e=i.match(t);return e?parseFloat(e[1]):null}function rf(i){let t=null,e=[],n=[];for(let s of String(i??"").split(/\r?\n/)){let r=s.trim().match(Lv),a=r?s.trim().slice(0,r.index).trim():s.trim();if(!a)continue;let o=a.match(/^([A-Za-z][\w -]*?)\s*:\s*(.*)$/),l=o?o[1].toLowerCase():null,c=o?o[2]:a,h=u=>{r?.[1].trim()&&(u.text=r[1].trim()),o&&l!==tf[u.kind]&&(u.label=o[1]),e.push(u)};if(l==="file"){t=c.trim();continue}if(l==="solid"){h({kind:"solid",name:c.trim()});continue}if(l==="sources"||l?.endsWith(" sources")){h({kind:"sources",text:c.trim()});continue}if(l==="view"){let u=Ji(c,new RegExp(`az=${Zi}`)),m=Ji(c,new RegExp(`el=${Zi}`));u!==null&&m!==null?h({kind:"view",az:u,el:m}):n.push(s);continue}if(l==="box"){let[u,m]=cl(c);u&&m?h({kind:"box",lo:u.map((p,x)=>Math.min(p,m[x])),hi:u.map((p,x)=>Math.max(p,m[x]))}):n.push(s);continue}if(/circle\s*[⌀ø]/i.test(c)){let u=Ji(c,new RegExp(`[\u2300\xF8]\\s*${Zi}`)),m=qn(c,"center"),p=qn(c,"axis"),x=Ji(c,new RegExp(`circumference\\s+${Zi}`));u!==null&&m?h({kind:"circle",d:u,center:m,axis:p,circumference:x}):n.push(s);continue}if(c.includes("\u2192")){let u=cl(c.split("\xB7")[0]),m=Ji(c,new RegExp(`len\\s+${Zi}`));if(u.length<2){n.push(s);continue}let[p,x]=u;/\barc\b/.test(c)?h({kind:"arc",a:p,b:x,length:m,r:Ji(c,new RegExp(`r=${Zi}`)),center:qn(c,"center"),axis:qn(c,"axis")}):/\bstraight\b/.test(c)?h({kind:"straight",a:p,b:x,length:m,dir:qn(c,"dir")}):h({kind:"curve",a:p,b:x,length:m});continue}if(/\bplane\b/.test(c)){let u=qn(c,"n "),m=qn(c,"thru");u&&m?h({kind:"plane",n:u,thru:m}):n.push(s);continue}if(/\bcylinder\b/.test(c)){let u=Ji(c,new RegExp(`r=${Zi}`)),m=qn(c,"axis"),p=qn(c,"dir");u!==null&&m&&p?h({kind:"cylinder",r:u,axis:m,dir:p}):n.push(s);continue}if(/\bcurved\b/.test(c)){let u=qn(c,"near");u?h({kind:"curved",near:u}):n.push(s);continue}let d=cl(c);if(d.length===1&&l?.startsWith("face")){h({kind:"face",point:d[0]});continue}if(d.length){for(let u of d)h({kind:"click",point:u});continue}n.push(s)}return{file:t,picks:e,unread:n}}var Kc=8,hl=new Ht(1557682),Mn=new Ht(16757284),Dv=[.52,.56,.6],Nv=.1,af=-45,of=35.264,mn=i=>[i.x,i.y,i.z],ci=i=>new O(i[0],i[1],i[2]),Uv=`
:host { display: block; position: relative; height: 420px; min-height: 120px; overflow: hidden;
  font: 13px/1.35 ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif;
  --cv-bg: #eff3f5; --cv-fg: #152429; --cv-muted: #42565b; --cv-panel: rgba(255,255,255,.92);
  --cv-line: rgba(21,52,58,.15); --cv-accent: #007670; --cv-active-ink: white; --cv-error: #b42318; color: var(--cv-fg); }
:host([data-theme="dark"]) { --cv-bg: #252b31; --cv-fg: #f2f7f7; --cv-muted: #c7d9da;
  --cv-panel: rgba(23,36,40,.94); --cv-line: rgba(209,239,235,.19); --cv-accent: #69dfcb;
  --cv-active-ink: #063b3a; --cv-error: #ff9e95; }
:host([transparent]) { --cv-bg: transparent; }
.stage { position: absolute; inset: 0; background: var(--cv-bg); }
canvas { display: block; width: 100%; height: 100%; touch-action: none; outline: none; }
.bar { position: absolute; top: 10px; right: 10px; display: flex; gap: 8px; }
.seg, .btn { display: flex; padding: 2px; background: var(--cv-panel); border: 1px solid var(--cv-line);
  border-radius: 18px; box-shadow: 0 2px 7px #15343a14;
  backdrop-filter: blur(8px); -webkit-backdrop-filter: blur(8px); overflow: hidden; }
button { all: unset; cursor: pointer; padding: 5px 12px; color: var(--cv-muted); font-weight: 550; border-radius: 16px; }
button:hover { color: var(--cv-fg); background: var(--cv-line); }
button:focus-visible, canvas:focus-visible { outline: 2px solid currentColor; outline-offset: -3px; }
button[aria-pressed="true"] { color: var(--cv-active-ink); background: var(--cv-accent); }
@media (pointer: coarse) { button { padding-block: 8px; } }
.info { position: absolute; left: 10px; bottom: 10px; padding: 3px 8px; border-radius: 6px; background: var(--cv-panel);
  border: 1px solid var(--cv-line); color: var(--cv-muted); font: 11px/1.4 ui-monospace, SFMono-Regular, Menlo, monospace;
  pointer-events: none; max-width: calc(100% - 20px); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.tip { position: absolute; padding: 4px 8px; border-radius: 7px; background: var(--cv-panel); border: 1px solid var(--cv-line);
  max-width: calc(100% - 38px); overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  pointer-events: none; transform: translate(12px, 12px); display: none; font-size: 12px; }
.toast { position: absolute; left: 50%; bottom: 12px; transform: translateX(-50%); padding: 5px 12px; border-radius: 8px;
  background: var(--cv-fg); color: var(--cv-bg); opacity: 0; transition: opacity .2s; pointer-events: none; }
:host([transparent]) .toast { color: #fff; background: #152429; }
.toast.show { opacity: .92; }
.status { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center; padding: 24px;
  text-align: center; color: var(--cv-muted); pointer-events: none; }
.status.error { color: var(--cv-error); pointer-events: auto; }
.status:empty { display: none; }
:host([data-loading]) .bar, :host([data-failed]) .bar, :host([data-failed]) .info { display: none; }
`,eh=class extends HTMLElement{static observedAttributes=["src","mode","theme","find","view","transparent"];constructor(){super();let t=this.attachShadow({mode:"open"});t.innerHTML=`<style>${Uv}</style>
      <div class="stage" part="stage"></div>
      <div class="bar" part="toolbar">
        <div class="seg" role="group" aria-label="Click mode">
          <button data-mode="select" title="Click a body to select it">Select</button>
          <button data-mode="pick" title="Click a face or edge to copy its geometry">Pick</button>
        </div>
        <div class="btn"><button data-act="fit" title="Frame everything (F)">Fit</button></div>
      </div>
      <div class="info" part="info"></div>
      <div class="tip"></div>
      <div class="toast" role="status"></div>
      <div class="status" part="status"></div>`,this.$=e=>t.querySelector(e),this.solids=[],this.loadTicket=0,this.lastPick=null,this.selected=-1,this.state={xray:new Set,hidden:new Set,lit:new Set},t.querySelectorAll("[data-mode]").forEach(e=>e.addEventListener("click",()=>this.setAttribute("mode",e.dataset.mode))),this.$("[data-act=fit]").addEventListener("click",()=>this.frame())}connectedCallback(){this.renderer||this.#u(),this.#x(),this.#E(),this.resizer.observe(this),this.visibility.observe(this),this.#w(),this.getAttribute("src")&&!this.scene&&this.#A(this.getAttribute("src"))}disconnectedCallback(){this.resizer?.disconnect(),this.visibility?.disconnect(),cancelAnimationFrame(this.frameId),this.frameId=0}attributeChangedCallback(t,e,n){!this.renderer||e===n||(t==="src"&&n&&this.#A(n),t==="mode"&&this.#E(),(t==="theme"||t==="transparent")&&this.#x(),(t==="find"||t==="view")&&this.solids.length&&this.#F())}get mode(){return this.getAttribute("mode")==="pick"?"pick":"select"}set mode(t){this.setAttribute("mode",t)}get digest(){return this.scene?.digest??null}get pick(){return this.lastPick}#u(){let t=new qo({antialias:!0,alpha:!0,preserveDrawingBuffer:!1});t.setPixelRatio(Math.min(devicePixelRatio||1,2)),t.toneMapping=Cr,t.toneMappingExposure=1,t.localClippingEnabled=!1,this.renderer=t,this.canvas=t.domElement,this.canvas.tabIndex=0,this.canvas.setAttribute("aria-label","3D view"),this.$(".stage").appendChild(this.canvas);let e=new Vi,n=new Ns(t);e.environment=n.fromScene(new il,.04).texture,e.environmentIntensity=.75,n.dispose();let s=new Ts(16777215,1.4);s.position.set(1,-1.2,2),e.add(s);let r=new Ts(16777215,.35);r.position.set(-1.2,.8,.3),e.add(r),this.lights=[s,r],this.world=e,this.model=new Cn,this.marks=new Cn,this.hoverMarks=new Cn,e.add(this.model,this.marks,this.hoverMarks);let a=new Je(35,1,.1,1e4);a.up.set(0,0,1),a.position.set(100,-100,80),this.camera=a;let o=new nl(a,this.canvas);o.rotateSpeed=2,o.panSpeed=2*Math.tan(je.degToRad(a.fov)/2),o.staticMoving=!0,o.noZoom=!0,o.addEventListener("change",()=>this.#t()),this.controls=o,this.lineMaterials=new Set,this.resizer=new ResizeObserver(()=>this.#k()),this.visibility=new IntersectionObserver(([l])=>{this.onScreen=l.isIntersecting,this.onScreen&&this.#w()}),this.onScreen=!0,this.#W(),matchMedia("(prefers-color-scheme: dark)").addEventListener?.("change",()=>this.#x())}#k(){let t=Math.max(1,this.clientWidth),e=Math.max(1,this.clientHeight);this.renderer.setSize(t,e,!1),this.camera.aspect=t/e,this.camera.updateProjectionMatrix(),this.controls.handleResize();let n=this.renderer.getDrawingBufferSize(new Ft);for(let s of this.lineMaterials)s.resolution.copy(n);this.#t()}#w(){if(this.frameId||!this.isConnected)return;let t=()=>{this.frameId=0,!(!this.isConnected||!this.onScreen)&&(this.controls.update(),this.needsRender&&(this.needsRender=!1,this.#G(),this.renderer.render(this.world,this.camera)),this.frameId=requestAnimationFrame(t))};this.frameId=requestAnimationFrame(t)}#t(){this.needsRender=!0}#x(){let t=this.getAttribute("theme")||"auto",e=t==="dark"||t==="auto"&&matchMedia("(prefers-color-scheme: dark)").matches;this.dataset.theme=e?"dark":"light",this.renderer&&(this.hasAttribute("transparent")?this.renderer.setClearColor(0,0):this.renderer.setClearColor(e?2435889:15725557,1)),this.#t()}#E(){this.shadowRoot.querySelectorAll("[data-mode]").forEach(t=>t.setAttribute("aria-pressed",String(t.dataset.mode===this.mode))),this.#p(),this.canvas&&(this.canvas.style.cursor=this.mode==="pick"?"crosshair":"")}async#A(t){let e=++this.loadTicket;this.#v(),this.dataset.loading="",delete this.dataset.failed,this.#o("Loading\u2026");try{let n=await fetch(t);if(!n.ok)throw new Error(`could not fetch ${t}: HTTP ${n.status}`);let s=await this.#z(n,e);if(e!==this.loadTicket)return;await this.#T(s,t,e)}catch(n){if(e!==this.loadTicket)return;this.#C(t,n)}}async loadBytes(t,e={}){!this.renderer&&this.isConnected&&this.#u();let n=e.file||e.name||"model";e.file?this.setAttribute("file",e.file):e.name&&this.setAttribute("file",e.name);let s=++this.loadTicket;this.#v(),this.dataset.loading="",delete this.dataset.failed,this.#o("Reading\u2026");try{let r=t instanceof Uint8Array?t:new Uint8Array(t);return await this.#T(r,n,s),this.scene}catch(r){if(s!==this.loadTicket)return null;throw this.#C(n,r),r}}async#T(t,e,n){this.#o("Reading\u2026");let[s,r]=await Promise.all([Bd(t),Promise.resolve().then(()=>Id(t,{name:e}))]);if(n!==this.loadTicket)return;this.#V(r,s,e),delete this.dataset.loading,this.#o("");let a=this.scene.bounds;this.dispatchEvent(new CustomEvent("load",{detail:{digest:s,solids:this.solids.map(o=>o.name),triangles:this.scene.triangles,bounds:{min:a.min.slice(),max:a.max.slice()},format:r.format}})),this.#F(),this.#H(n)}#C(t,e){this.#v(),delete this.dataset.loading,this.dataset.failed="";let n=`${Ov(t)}: ${e.message||e}`;this.#o(n,!0),this.dispatchEvent(new CustomEvent("error",{detail:{message:n,src:t}}))}async#z(t,e){let n=Number(t.headers.get("content-length"))||0;if(!t.body?.getReader)return new Uint8Array(await t.arrayBuffer());let s=t.body.getReader(),r=[],a=0;for(;;){let{done:c,value:h}=await s.read();if(c)break;if(e!==this.loadTicket)return s.cancel(),new Uint8Array(0);r.push(h),a+=h.length,n>2e6&&this.#o(`Loading ${(a/1e6).toFixed(1)} of ${(n/1e6).toFixed(1)} MB`)}if(n&&a!==n&&!t.headers.get("content-encoding"))throw new Error(`the download stopped at ${a} of ${n} bytes`);let o=new Uint8Array(a),l=0;for(let c of r)o.set(c,l),l+=c.length;return o}#v(){this.edgeWorker?.terminate(),this.edgeWorker=null;for(let t of this.solids)t.mesh.geometry.dispose(),t.mesh.material.dispose(),t.lines?.geometry.dispose(),t.lines?.material.dispose();this.model.clear(),this.#e(this.marks),this.#e(this.hoverMarks),this.solids=[],this.scene=null,this.selected=-1,this.lastPick=null,this.state={xray:new Set,hidden:new Set,lit:new Set},this.$(".info").textContent="",this.#t()}#V(t,e,n){let s=Fd(t.solids);this.scene={digest:e,format:t.format,meta:t.meta,triangles:Od(t.solids),bounds:s,src:n},t.solids.forEach((r,a)=>{let o=new ke;o.setAttribute("position",new Ae(r.positions,3)),r.normals&&o.setAttribute("normal",new Ae(r.normals,3)),o.setIndex(new Ae(r.indices,1)),r.normals||o.computeVertexNormals(),o.computeBoundingBox(),o.computeBoundingSphere(),r.colors&&o.setAttribute("color",new Ae(r.colors,3));let l=r.color||(r.colors?[1,1,1]:Dv),c=new Ht().setRGB(l[0],l[1],l[2],zi),h=new vi({color:c,roughness:.55,metalness:0,side:pn,vertexColors:!!r.colors,polygonOffset:!0,polygonOffsetFactor:1,polygonOffsetUnits:1}),d=new xe(o,h);d.userData.index=a,this.model.add(d);let u=.2126*l[0]+.7152*l[1]+.0722*l[2];this.solids.push({index:a,name:r.name,data:r,mesh:d,color:c,box:o.boundingBox.clone(),edgeColor:new Ht(u<.06?9149601:1385513),chunks:Zd(r.positions,r.indices),faceKinds:new Map,edges:null,lines:null})}),this.$(".info").textContent=`sha256 ${e.slice(0,12)} \xB7 ${this.solids.length} solid${this.solids.length===1?"":"s"} \xB7 ${this.scene.triangles.toLocaleString("en-US")} triangles`,this.$(".info").title=`SHA-256 ${e}`,this.#h(af,of,this.#s())}#H(t){let e=this.solids.slice(),n=(o,l)=>{if(t!==this.loadTicket||(o.edges=l,!l.lines.length))return;let c=new ke;c.setAttribute("position",new Ae(l.points,3)),c.setIndex(new Ae(l.lines,1));let h=new Hi({color:o.edgeColor,transparent:!0,opacity:.6,depthWrite:!1});o.lines=new Es(c,h),o.lines.renderOrder=2,o.mesh.add(o.lines),this.#c(o)},s=()=>{let o=()=>{if(t!==this.loadTicket||!e.length)return;let l=e.shift();n(l,Jc(l.data.positions,l.data.indices,l.data.faces)),setTimeout(o,0)};o()};if(this.hasAttribute("no-worker")){s();return}let r;try{r=new Worker(new URL("./edges-worker.js",import.meta.url),{type:"module"})}catch{s();return}this.edgeWorker=r;let a=()=>{let o=e[0];if(!o){r.terminate(),this.edgeWorker===r&&(this.edgeWorker=null);return}r.postMessage({id:o.index,positions:o.data.positions.slice(),indices:o.data.indices.slice(),faces:o.data.faces.slice()})};r.onmessage=({data:o})=>{let l=e.shift();o.error?this.#a(`Edges of ${l.name} could not be computed: ${o.error}`):n(l,o),a()},r.onerror=o=>{o.preventDefault?.(),r.terminate(),this.edgeWorker===r&&(this.edgeWorker=null),s()},a()}#c(t){let{xray:e,hidden:n,lit:s}=this.state,r=e.has(t.index),a=t.mesh.material;t.mesh.visible=!n.has(t.index),a.transparent=r,a.opacity=r?Nv:1,a.depthWrite=!r,t.mesh.renderOrder=r?3:0;let o=t.index===this.selected||s.has(t.index),l=t.index===this.hoverSolid&&this.mode==="select"&&!o;a.emissive.copy(o?Mn:hl).multiplyScalar(o?.18:l?.12:0),a.needsUpdate=!0,t.lines&&(t.lines.material.color.copy(o?Mn:t.edgeColor),t.lines.material.opacity=r?.14:o?.9:.6),this.#t()}#i(){for(let t of this.solids)this.#c(t)}#s(){let t=this.scene.bounds;return new _e(ci(t.min),ci(t.max))}#R(t){let e=new _e;for(let n of t)e.union(this.solids[n].box);return e}#h(t,e,n){if(n.isEmpty())return;let s=n.getCenter(new O),r=Math.max(n.getSize(new O).length()/2,.001),a=je.degToRad(t),o=je.degToRad(e),l=new O(Math.cos(o)*Math.cos(a),Math.cos(o)*Math.sin(a),Math.sin(o));this.camera.up.set(0,0,1),Math.abs(l.z)>.999&&this.camera.up.set(-Math.cos(a),-Math.sin(a),0);let c=new O().crossVectors(this.camera.up,l).normalize(),h=new O().crossVectors(l,c),d=Math.tan(je.degToRad(this.camera.fov)/2),u=d*this.camera.aspect,m=r*.1;for(let p=0;p<8;p++){let x=new O(p&1?n.max.x:n.min.x,p&2?n.max.y:n.min.y,p&4?n.max.z:n.min.z).sub(s),f=x.dot(l);m=Math.max(m,f+Math.abs(x.dot(c))/(u*.88),f+Math.abs(x.dot(h))/(d*.88))}this.camera.position.copy(s).addScaledVector(l,m),this.camera.lookAt(s),this.controls.target.copy(s),this.radius=Math.max(r,this.#s().getSize(new O).length()/2),this.#t()}#P(){let t=this.camera.position.clone().sub(this.controls.target).normalize();return{az:je.radToDeg(Math.atan2(t.y,t.x)),el:je.radToDeg(Math.asin(je.clamp(t.z,-1,1)))}}#G(){if(!this.scene)return;let t=this.#s(),e=t.getCenter(new O),n=t.getSize(new O).length()/2||1,s=this.camera.position.distanceTo(e),r=Math.max(s-n*1.5,s*.002,.001),a=s+n*2;(r!==this.camera.near||a!==this.camera.far)&&(this.camera.near=r,this.camera.far=a,this.camera.updateProjectionMatrix())}#I(t,e){let n=this.camera.position,s=this.controls.target,r=(this.radius||1)*.001;e<1&&n.distanceTo(t)*e<r||(n.sub(t).multiplyScalar(e).add(t),s.sub(t).multiplyScalar(e).add(t),this.#t())}#L(t,e){let n=this.#d(t,e,{ghosts:!0});if(n)return n.point;let s=this.#D(t,e),r=this.camera.getWorldDirection(new O),a=new un().setFromNormalAndCoplanarPoint(r,this.controls.target);return s.intersectPlane(a,new O)||this.controls.target.clone()}#W(){let t=this.canvas,e=new Map,n=0;t.addEventListener("wheel",r=>{if(!this.scene)return;r.preventDefault();let a=r.deltaMode===1?33:r.deltaMode===2?400:1,o=Math.exp(je.clamp(r.deltaY*a,-200,200)*.0015);this.#I(this.#L(r.clientX,r.clientY),o)},{passive:!1}),t.addEventListener("pointerdown",r=>{this.down={x:r.clientX,y:r.clientY,time:performance.now(),moved:!1},r.pointerType==="touch"&&(e.set(r.pointerId,{x:r.clientX,y:r.clientY}),e.size===2&&(n=cf(e)),e.size>1&&this.down&&(this.down.moved=!0)),this.#p()}),t.addEventListener("pointermove",r=>{if(this.down&&Math.hypot(r.clientX-this.down.x,r.clientY-this.down.y)>5&&(this.down.moved=!0),r.pointerType==="touch"){if(!e.has(r.pointerId))return;if(e.set(r.pointerId,{x:r.clientX,y:r.clientY}),e.size===2&&n){let a=cf(e);if(a>0){let[o,l]=[...e.values()];this.#I(this.#L((o.x+l.x)/2,(o.y+l.y)/2),n/a),n=a}}return}r.buttons||(this.hoverAt=[r.clientX,r.clientY],this.hoverFrame||(this.hoverFrame=requestAnimationFrame(()=>{this.hoverFrame=0,this.hoverAt&&this.#$(...this.hoverAt)})))});let s=r=>{e.delete(r.pointerId),e.size<2&&(n=0);let a=this.down;this.down=null,!(r.type!=="pointerup"||!a||a.moved||performance.now()-a.time>600||e.size)&&(r.button!==0&&r.pointerType==="mouse"||this.#X(r.clientX,r.clientY))};t.addEventListener("pointerup",s),t.addEventListener("pointercancel",s),t.addEventListener("pointerleave",()=>{this.hoverAt=null,this.#p()}),t.addEventListener("keydown",r=>{r.key==="f"||r.key==="F"?this.frame():r.key==="Escape"?this.clear():(r.key==="p"||r.key==="P")&&(this.mode=this.mode==="pick"?"select":"pick")})}#D(t,e){let n=this.canvas.getBoundingClientRect(),s=new Ft((t-n.left)/n.width*2-1,-((e-n.top)/n.height)*2+1),r=new Mr;return r.setFromCamera(s,this.camera),r.ray}#d(t,e,{ghosts:n=!1}={}){if(!this.scene)return null;let s=this.#D(t,e),r=this.#f(s.origin,s.direction,a=>!this.state.xray.has(a.index));return r||!n?r:this.#f(s.origin,s.direction,a=>this.state.xray.has(a.index))}#f(t,e,n,s=1/0){let r=null,a=new _e,o=new O,l=new ni(t,e);for(let c of this.solids){if(!c.mesh.visible||!n(c)||(a.copy(c.box),(a.containsPoint(t)?0:l.intersectBox(a,o)?o.distanceTo(t):1/0)>=(r?r.distance:s)))continue;let d=Jd(t,e,c.data.positions,c.data.indices,c.chunks,r?r.distance:s);d&&(r={solid:c,triangle:d.triangle,distance:d.t,point:t.clone().addScaledVector(e,d.t)})}return r}#$(t,e){if(!this.scene||this.down)return;let n=this.getBoundingClientRect();if(this.mode==="select"){let r=this.#d(t,e,{ghosts:!0}),a=r?r.solid.index:-1;if(a!==this.hoverSolid){let o=this.solids[this.hoverSolid];this.hoverSolid=a,o&&this.#c(o),r&&this.#c(r.solid)}this.#r(r?r.solid.name:"",t-n.left,e-n.top);return}let s=this.#U(t,e);this.#e(this.hoverMarks),s?.edge?(this.hoverMarks.add(this.#M(s.edge.points,hl,3)),this.#r(`${s.solid.name} \xB7 ${Fv(s.edge)}`,t-n.left,e-n.top)):s?.face>=0?(this.hoverMarks.add(this.#g(s.solid,s.face,hl,.35)),this.#r(`${s.solid.name} \xB7 face ${s.face} \xB7 ${this.#m(s.solid,s.face).kind}`,t-n.left,e-n.top)):s?.region?(this.hoverMarks.add(this.#l(s.solid,Gr(s.region.triangles),hl,.35)),this.#r(`${s.solid.name} \xB7 ${Xd(s.region.kind,bn)}`,t-n.left,e-n.top)):s?this.#r(`${s.solid.name} \xB7 a click gives a point`,t-n.left,e-n.top):this.#r("",0,0),this.#t()}#r(t,e,n){let s=this.$(".tip");if(s.textContent=t,s.style.display=t?"block":"none",!t)return;let r=s.offsetWidth;s.style.left=`${Math.min(e,this.clientWidth-r-16)}px`,s.style.top=`${Math.min(n,this.clientHeight-40)}px`}#p(){this.$(".tip").style.display="none",this.hoverMarks?.children.length&&(this.#e(this.hoverMarks),this.#t());let t=this.solids[this.hoverSolid];this.hoverSolid=-1,t&&this.#c(t)}#X(t,e){if(!this.scene)return;if(this.canvas.focus({preventScroll:!0}),this.mode==="select"){let s=this.#d(t,e,{ghosts:!0});this.#N(s?s.solid.index:-1);return}let n=this.#U(t,e);if(!n){this.#e(this.marks),this.#t();return}this.#j(n)}#N(t,{emit:e=!0}={}){if(this.selected=t,this.state.lit.clear(),this.state.xray=new Set(t<0?[]:this.solids.filter(n=>n.index!==t).map(n=>n.index)),this.#e(this.marks),this.#i(),e){let n=this.solids[t];this.dispatchEvent(new CustomEvent("select",{detail:n?{solid:n.name,index:t,triangles:n.data.indices.length/3,bounds:{min:n.box.min.toArray(),max:n.box.max.toArray()}}:{solid:null}}))}}#U(t,e){let n=this.#d(t,e),s=this.#q(t,e);if(s&&!this.#Y(s.point,s.solid))return s;if(!n)return null;let r=Zc(n.solid.data.faces,n.triangle),a=r<0&&!n.solid.data.faces.length?this.#y(n.solid,n.triangle,n.point):null;return{solid:n.solid,triangle:n.triangle,face:r,region:a,point:n.point}}#y(t,e,n){t.regionIndex??=Gd(t.data.positions,t.data.indices);let s=Wd(t.regionIndex,e);return{triangles:s,kind:$d(t.data.positions,t.data.indices,s,n)}}#q(t,e){let n=this.canvas.getBoundingClientRect(),s=t-n.left,r=e-n.top,a=new Jt().multiplyMatrices(this.camera.projectionMatrix,this.camera.matrixWorldInverse),o=n.width/(2*Kc),l=n.height/(2*Kc),c=new Jt().set(o,0,0,-o*(2*s/n.width-1),0,l,0,-l*(1-2*r/n.height),0,0,1,0,0,0,0,1),h=new zn().setFromProjectionMatrix(c.multiply(a)),d=a.elements,u=(A,C)=>{let v=A[C*3],b=A[C*3+1],D=A[C*3+2],E=d[3]*v+d[7]*b+d[11]*D+d[15];return E<=1e-6?null:{x:((d[0]*v+d[4]*b+d[8]*D+d[12])/E*.5+.5)*n.width,y:(-(d[1]*v+d[5]*b+d[9]*D+d[13])/E*.5+.5)*n.height,depth:(d[2]*v+d[6]*b+d[10]*D+d[14])/E,w:E}},m=new _e,p=null;for(let A of this.solids){if(!A.edges||!A.mesh.visible||this.state.xray.has(A.index)||!h.intersectsBox(A.box))continue;let{points:C,starts:v,boxes:b}=A.edges;for(let D=0;D+1<v.length;D++){if(m.min.fromArray(b,D*6),m.max.fromArray(b,D*6+3),!h.intersectsBox(m))continue;let E=u(C,v[D]);for(let P=v[D]+1;P<v[D+1];P++){let I=u(C,P);if(E&&I){let F=I.x-E.x,L=I.y-E.y,V=F*F+L*L,G=V?je.clamp(((s-E.x)*F+(r-E.y)*L)/V,0,1):0,H=Math.hypot(s-E.x-G*F,r-E.y-G*L),st=E.depth+(I.depth-E.depth)*G;H<=Kc&&(!p||H<p.d-1.5||Math.abs(H-p.d)<=1.5&&st<p.depth)&&(p={s:A,c:D,p:P,t:G*E.w/((1-G)*I.w+G*E.w),d:H,depth:st})}E=I}}}if(!p)return null;let{s:x,c:f,p:_,t:y}=p,w=x.edges.points,M=new O().fromArray(w,(_-1)*3).lerp(new O().fromArray(w,_*3),y);return{solid:x,edge:this.#b(x,f),chain:f,point:M}}#b(t,e){if(t.edgeRecords??=new Map,!t.edgeRecords.has(e)){let{points:n,starts:s,pairs:r}=t.edges,a=[];for(let l=s[e];l<s[e+1];l++)a.push($e(n[l*3],n[l*3+1],n[l*3+2]));let o=Vd(a);o.faces=[r[e*2],r[e*2+1]],t.edgeRecords.set(e,o)}return t.edgeRecords.get(e)}#Y(t){let e=this.camera.position.clone(),n=e.distanceTo(t),s=t.clone().sub(e).normalize(),r=this.#f(e,s,a=>!this.state.xray.has(a.index),n);return!!r&&r.distance<n-Math.max(.05,n*.002)}#m(t,e){if(!t.faceKinds.has(e)){let n=t.data.faces;t.faceKinds.set(e,Hd(t.data.positions,t.data.normals,t.data.indices,n[e*2],n[e*2+1]))}return t.faceKinds.get(e)}#S(t,e){return e>=0&&t.data.faceSources?t.data.faceSources[e]:null}#Z(t,e){return t.data.features.filter(n=>n.triangles.some(([s,r])=>s<=e&&e<=r)).map(n=>({id:n.id,label:n.label??n.id,key:`${hf(t.name)}::${n.id}`}))}#J(){if(this.getAttribute("file"))return this.getAttribute("file");let t=String(this.scene.src).split(/[?#]/)[0];try{let e=new URL(t,document.baseURI);return e.origin===location.origin?decodeURIComponent(e.pathname).replace(/^\/+/,""):e.href}catch{return t}}#j(t){let e=t.solid,n=[{kind:"solid",name:e.name}],s,r=null,a=-1,o=t.triangle??-1;if(this.#e(this.marks),t.edge){let u=t.edge;s=lf(u),n.push(s);let[m,p]=u.faces;[m,p].forEach((f,_)=>{if(f<0||!e.data.faces.length)return;n.push({...Hr(this.#m(e,f)),label:_?"faceB":"faceA"});let y=this.#S(e,f);y&&n.push({kind:"sources",records:y})}),r=[m,p].filter(f=>f>=0).flatMap(f=>this.#S(e,f)||[]),e.data.faceSources||(r=null),a=[m,p],this.marks.add(this.#M(u.points,Mn,4));let x=u.kind==="circle"||u.kind==="arc"?[u.center]:[];u.kind!=="circle"&&x.push(u.a,u.b),this.marks.add(this.#_(x.map(f=>new O(f.x,f.y,f.z)),16742938))}else t.face>=0?(a=t.face,s=Hr(this.#m(e,a)),n.push(s),r=this.#S(e,a),r&&n.push({kind:"sources",records:r}),this.marks.add(this.#g(e,a,Mn,.45))):t.region?(s=Hr(t.region.kind),n.push(s),this.marks.add(this.#l(e,Gr(t.region.triangles),Mn,.45))):s={kind:"click",point:mn(t.point)};let l=mn(t.point);s.kind!=="click"?n.push({kind:"click",point:l}):n.push(s),this.marks.add(this.#_([t.point],2278750));let c={file:this.#J(),picks:n},h=ef(c),d=o>=0?this.#Z(e,o):[];this.lastPick={text:h,pick:s,request:c,solid:e.name,face:a,sources:r,features:d,point:l,digest:this.scene.digest},this.#t(),this.#K(h),this.dispatchEvent(new CustomEvent("pick",{detail:{...this.lastPick}}))}async#K(t){try{await navigator.clipboard.writeText(t),this.#a("Pick copied")}catch{this.#a("Pick ready (the page did not allow copying)")}}#a(t){let e=this.$(".toast");e.textContent=t,e.classList.add("show"),clearTimeout(this.toastTimer),this.toastTimer=setTimeout(()=>e.classList.remove("show"),1800)}#o(t,e=!1){let n=this.$(".status");n.textContent=t,n.classList.toggle("error",e)}#e(t){for(let e of[...t.children])t.remove(e),e.geometry?.dispose(),e.material&&(this.lineMaterials.delete(e.material),e.material.dispose())}#g(t,e,n,s){return this.#l(t,[[t.data.faces[e*2],t.data.faces[e*2+1]]],n,s)}#l(t,e,n,s){let{positions:r,indices:a}=t.data,o=e.reduce((u,[m,p])=>u+(p-m+1),0),l=new Float32Array(o*9),c=0;for(let[u,m]of e)for(let p=u*3;p<(m+1)*3;p++){let x=a[p]*3;l[c++]=r[x],l[c++]=r[x+1],l[c++]=r[x+2]}let h=new ke;h.setAttribute("position",new Ae(l,3));let d=new xe(h,new ws({color:n,transparent:!0,opacity:s,side:pn,depthWrite:!1,polygonOffset:!0,polygonOffsetFactor:-2,polygonOffsetUnits:-2}));return d.renderOrder=5,d}#M(t,e,n){let s=[];for(let l=1;l<t.length;l++)s.push(t[l-1].x,t[l-1].y,t[l-1].z,t[l].x,t[l].y,t[l].z);let r=new Os().setPositions(s),a=new Bs({color:e,linewidth:n,depthTest:!1,transparent:!0});a.resolution.copy(this.renderer.getDrawingBufferSize(new Ft)),a.linewidth=n*this.renderer.getPixelRatio(),this.lineMaterials.add(a);let o=new ol(r,a);return o.renderOrder=10,o.frustumCulled=!1,o}#_(t,e){let n=new ke().setFromPoints(t),s=new cr(n,new As({color:e,size:9,sizeAttenuation:!1,depthTest:!1,transparent:!0}));return s.renderOrder=11,s.frustumCulled=!1,s}#F(){if(!this.scene)return;let t=new URLSearchParams(location.search),e=this.getAttribute("find")??t.get("find"),n=this.getAttribute("view")??t.get("view"),s=null;if(n){let[r,a]=n.split(",").map(Number);Number.isFinite(r)&&Number.isFinite(a)?s={az:r,el:a}:this.#a(`view="${n}" is not "azimuth,elevation" in degrees`)}e?this.find(e,s??void 0):s&&this.#h(s.az,s.el,this.#s())}find(t,e){if(!this.scene)return null;this.#O();let n=String(t??"").trim(),s=null,r=rf(n),a=r.picks.filter(h=>!["solid","view","sources"].includes(h.kind)),o=r.picks.filter(h=>h.kind==="solid").map(h=>h.name),l=r.picks.find(h=>h.kind==="view");e??=l?{az:l.az,el:l.el}:void 0,a.length?s=this.#tt(a,o):o.length?s=this.#B(o):n.includes("::")?s=this.#Q(n):n&&(s=this.#B(n.split(",").map(h=>h.trim()).filter(Boolean)));let c={query:n,found:!!s?.box&&!s.box.isEmpty(),solids:s?[...s.solids].map(h=>this.solids[h].name):[],missing:s?.missing??[]};if(!c.found)this.#a(`Nothing here matches "${n.length>60?`${n.slice(0,57)}\u2026`:n}"`),e&&this.#h(e.az,e.el,this.#s());else{let{az:h,el:d}=e??(a.length?this.#P():{az:af,el:of});this.#h(h,d,s.box.clone().expandByScalar(Math.max(1,s.box.getSize(new O).length()*.35))),this.#et(s),c.missing.length&&this.#a(`Not found: ${c.missing.join("; ")}`)}return this.dispatchEvent(new CustomEvent("find",{detail:c})),this.#t(),c}#O(){this.selected=-1,this.state.lit.clear(),this.state.xray.clear(),this.#e(this.marks),this.#i()}#n(t){let e=Ki(t);if(!e)return[];let n=this.solids.filter(s=>Ki(s.name)===e||Ki(hf(s.name))===e);return n.length?n:e.length<2?[]:this.solids.filter(s=>Ki(s.name).includes(e))}#B(t){let e=new Set,n=[];for(let s of t){let r=this.#n(s);r.length||n.push(s);for(let a of r)e.add(a.index)}if(!e.size)return{box:new _e,solids:e,missing:n};for(let s of e)this.state.lit.add(s);return this.state.xray=new Set(this.solids.filter(s=>!e.has(s.index)).map(s=>s.index)),this.#i(),{box:this.#R(e),solids:e,missing:n,bodies:!0}}#Q(t){let e=t.lastIndexOf("::"),n=t.slice(0,e).trim(),s=Ki(t.slice(e+2)),r=new Set,a=new _e,o=[];for(let l of this.#n(n))for(let c of l.data.features){if(Ki(c.id)!==s&&Ki(c.label??"")!==s)continue;r.add(l.index);let h=this.#l(l,c.triangles,Mn,.55);h.geometry.computeBoundingBox(),a.union(h.geometry.boundingBox),this.marks.add(h),o.push(...Qc(h.geometry.boundingBox))}return{box:a,solids:r,targets:o,missing:r.size?[]:[t]}}#tt(t,e){let n=e.length?e.flatMap(d=>this.#n(d)):this.solids,s=new Set,r=new _e,a=[],o=[],l=(d,u)=>{s.add(d?.index??-1);for(let m of u)r.expandByPoint(m),a.push(m)},c=t.find(d=>d.kind==="click"),h=c?ci(c.point):null;for(let d of t){let u=d.text?`${d.kind} "${d.text}"`:d.kind;if(d.kind==="click"){let m=ci(d.point);this.marks.add(this.#_([m],2278750)),l(null,[m])}else if(d.kind==="box"){let m=new _e(ci(d.lo),ci(d.hi)),p=new Er(m,Mn);p.material.depthTest=!1,p.renderOrder=10,this.marks.add(p),l(null,Qc(m))}else if(d.kind==="face"){let m=ci(d.point),p=null;for(let y of n){if(!y.box.clone().expandByScalar(Wr).containsPoint(m))continue;let w=jc(m,y.data.positions,y.data.indices,y.chunks,p?p.distance:Wr);w&&(p={...w,s:y})}if(!p){o.push(u);continue}let x=Zc(p.s.data.faces,p.triangle),f=x>=0?null:p.s.data.faces.length?[[p.triangle,p.triangle]]:Gr(this.#y(p.s,p.triangle,m).triangles),_=x>=0?this.#g(p.s,x,Mn,.5):this.#l(p.s,f,Mn,.6);this.marks.add(_),this.marks.add(this.#_([m],2278750)),l(p.s,[m,...th(_)])}else if(["plane","cylinder","curved"].includes(d.kind)){let m=null;for(let x of n)for(let f=0;f<x.data.faces.length/2;f++){let _=nf(d,Hr(this.#m(x,f)));_<=Wr&&(!m||_<m.score)&&(m={s:x,f,score:_})}if(!m){let x=h??(d.thru?ci(d.thru):d.near?ci(d.near):null),f=null;for(let y of x?n:[]){if(y.data.faces.length||!y.box.clone().expandByScalar(1).containsPoint(x))continue;let w=jc(x,y.data.positions,y.data.indices,y.chunks,f?f.distance:1);w&&(f={...w,s:y})}if(!f){o.push(u);continue}let _=this.#l(f.s,Gr(this.#y(f.s,f.triangle,x).triangles),Mn,.5);this.marks.add(_),l(f.s,th(_));continue}let p=this.#g(m.s,m.f,Mn,.5);this.marks.add(p),l(m.s,th(p))}else{let m=null;for(let x of n){if(!x.edges){let f=Jc(x.data.positions,x.data.indices,x.data.faces);x.edges=f}for(let f=0;f+1<x.edges.starts.length;f++){let _=sf(d,lf(this.#b(x,f)));_<=Wr&&(!m||_<m.score)&&(m={s:x,c:f,score:_})}}if(!m){o.push(u);continue}let p=this.#b(m.s,m.c);this.marks.add(this.#M(p.points,Mn,4)),l(m.s,p.points.map(x=>new O(x.x,x.y,x.z)))}}return s.delete(-1),{box:r,solids:s,targets:a,missing:o}}#et(t){if(t.bodies)return;let e=t.targets?.length?t.targets:Qc(t.box),n=this.camera.position.clone(),s=Math.max(1,Math.floor(e.length/48));for(let r=0;r<e.length;r+=s){let a=e[r],o=n.distanceTo(a),l=a.clone().sub(n).normalize();for(;;){let c=this.#f(n,l,h=>!this.state.xray.has(h.index),o-Math.max(.05,o*.002));if(!c)break;this.state.xray.add(c.solid.index)}}this.#i()}frame(t){if(!this.scene)return;let e=t==null?[]:Array.isArray(t)?t:[t],n=new Set(e.flatMap(a=>this.#n(a)).map(a=>a.index)),{az:s,el:r}=this.#P();this.#h(s,r,n.size?this.#R(n):e.length?new _e:this.#s())}highlight(t){for(let e of[].concat(t??[]))for(let n of this.#n(e))this.state.lit.add(n.index);this.#i()}only(t){let e=new Set([].concat(t??[]).flatMap(n=>this.#n(n)).map(n=>n.index));if(e.size){for(let n of this.solids)e.has(n.index)?this.state.xray.delete(n.index):this.state.xray.add(n.index);this.#i()}}xray(t){for(let e of[].concat(t??[]))for(let n of this.#n(e))this.state.xray.add(n.index);this.#i()}select(t){let e=t==null?null:this.#n(t)[0];this.#N(e?e.index:-1)}clear(){this.#O(),this.#p(),this.lastPick=null,this.dispatchEvent(new CustomEvent("select",{detail:{solid:null}}))}snapshot(){return this.renderer.render(this.world,this.camera),this.canvas.toDataURL("image/png")}};function lf(i){switch(i.kind){case"straight":return{kind:"straight",a:mn(i.a),b:mn(i.b),length:i.length,dir:mn(i.dir)};case"arc":return{kind:"arc",a:mn(i.a),b:mn(i.b),length:i.length,r:i.radius,center:mn(i.center),axis:mn(i.axis)};case"circle":return{kind:"circle",d:i.radius*2,center:mn(i.center),axis:mn(i.axis),circumference:i.length};default:return{kind:"curve",a:mn(i.a),b:mn(i.b),length:i.length}}}function Fv(i){return i.kind==="circle"?`circle \u2300${(i.radius*2).toFixed(3)}`:i.kind==="arc"?`arc r=${i.radius.toFixed(3)}`:`${i.kind} edge \xB7 ${i.length.toFixed(3)} mm`}function Qc(i){let t=i.getCenter(new O),e=[t];for(let n=0;n<8;n++)e.push(new O(n&1?i.max.x:i.min.x,n&2?i.max.y:i.min.y,n&4?i.max.z:i.min.z).lerp(t,.1));return e}function th(i){let t=i.geometry.attributes.position.array,e=[],n=Math.max(1,Math.floor(t.length/3/64));for(let s=0;s<t.length/3;s+=n)e.push(new O(t[s*3],t[s*3+1],t[s*3+2]));return e}function cf(i){let[t,e]=[...i.values()];return Math.hypot(t.x-e.x,t.y-e.y)}function Ki(i){return String(i).toLowerCase().replace(/[^a-z0-9]/g,"")}function hf(i){let t=/^(.*)\/(\d+)$/.exec(i);return t?t[1]:i}function Ov(i){return String(i).split(/[?#]/)[0].split("/").pop()||String(i)}customElements.get("bomcad-viewer")||customElements.define("bomcad-viewer",eh);var Bv=/^[A-Za-z0-9._-]{1,64}$/,kv=/^[^/\\\0]+$/;function $r(i){let t=String(i??"").trim();if(!t||!Bv.test(t))throw new Error(`Invalid project handle: ${JSON.stringify(i)}`);return t}function uf(i){let t=String(i??"").trim();if(!t)throw new Error("Empty asset filename");let e=t.split(/[\\/]/).pop()||"";if(!e||e==="."||e===".."||!kv.test(e)||e.includes(".."))throw new Error(`Unsafe asset basename: ${JSON.stringify(i)}`);return e}function ih(i,t,e,n){let s=Number(i);return Number.isFinite(s)?Math.max(t,Math.min(e,Math.round(s))):n}function ce(i={}){let t={};for(let[e,n]of Object.entries(i))n!=null&&(typeof n=="string"&&n.trim()===""||(t[e]=n));return t}function df(i){if(!i||typeof i!="object"||Array.isArray(i))throw new Error("View must be a JSON object");let t={};for(let[e,n]of Object.entries(i))n!=null&&(typeof n=="string"&&n===""||(t[e]=n));if(!t.view)throw new Error("View object must specify 'view'");return JSON.stringify(t)}function ff(i,t){let e=$r(i),n=df(t);return`/api/scene?project=${encodeURIComponent(e)}&view=${encodeURIComponent(n)}`}function Li(i,t,e=1e3,n=750){let s=$r(i),r=df(t),a=ih(e,160,2400,1e3),o=ih(n,120,2400,750);return`/api/render?project=${encodeURIComponent(s)}&view=${encodeURIComponent(r)}&w=${a}&h=${o}`}function pf(i,t,e=320){let n=$r(i),s=String(t??"").trim();if(!s)throw new Error("Thumbnail name is required");let r=ih(e,64,1024,320);return`/api/thumb?project=${encodeURIComponent(n)}&name=${encodeURIComponent(s)}&px=${r}`}function mf(i,t){let e=$r(i),n=String(t??"").trim();if(!n||n.includes("\0")||n.split(/[\\/]/).includes(".."))throw new Error(`Unsafe guide name: ${JSON.stringify(t)}`);return`/api/guide?project=${encodeURIComponent(e)}&name=${encodeURIComponent(n)}`}function gf(i,t,e){let n=$r(i),s=String(t??"").trim();if(!s||s.includes("/")||s.includes("\\")||s.includes(".."))throw new Error(`Unsafe change id: ${JSON.stringify(t)}`);let r=uf(e);return`/api/change-pic?project=${encodeURIComponent(n)}&change=${encodeURIComponent(s)}&file=${encodeURIComponent(r)}`}function _f(i,t="model.mesh"){let e=String(t||"model.mesh").split(/[\\/]/).pop()||"model.mesh",n=e.replace(/\.[^.]+$/,"")||"model";if(i&&i.length>=4){let s=new DataView(i.buffer,i.byteOffset,i.byteLength);if(s.getUint32(0,!0)===1179937895)return`${n}.glb`;let r=s.getUint32(0,!0);if(r>=2&&4+r<=i.length&&i[4]===123)return`${n}.mesh`}return e}function ue(i){if(i==null||i==="")return null;let t=Number(i);return Number.isFinite(t)?t:null}function sh(i){let t=ue(i);if(t===null||t<0)return"\u2014";let e=Math.round(t);if(e<60)return`${e}s`;let n=Math.round(e/60),s=Math.floor(n/60),r=n%60;return s===0?`${r}m`:r===0?`${s}h`:`${s}h ${r}m`}function rh(i){let t=ue(i);if(t===null||t<0)return"\u2014";if(t===0)return"0m";if(t<1)return`${Math.round(t*60)}s`;let e=Math.round(t),n=Math.floor(e/60),s=e%60;return n===0?`${s}m`:s===0?`${n}h`:`${n}h ${s}m`}function ks(i){let t=ue(i);return t===null?"\u2014":new Intl.NumberFormat("en-US",{style:"currency",currency:"USD",minimumFractionDigits:2,maximumFractionDigits:2}).format(t)}function Fn(i,t=3){let e=ue(i);if(e===null)return"\u2014";let n=e.toFixed(t).replace(/\.?0+$/,"");return`${n==="-0"?"0":n} mm`}function Xr(i){let t=ue(i);return t===null?"\u2014":t===0?"0 mm\xB3":Math.abs(t)<.01?`${t.toFixed(4).replace(/\.?0+$/,"")} mm\xB3`:Math.abs(t)<10?`${t.toFixed(2).replace(/\.?0+$/,"")} mm\xB3`:`${t.toFixed(1).replace(/\.?0+$/,"")} mm\xB3`}function ah(i){let t=ue(i);return t===null||t<0?"\u2014":t>=1e3?`${(t/1e3).toFixed(2).replace(/\.?0+$/,"")} kg`:t>=100?`${Math.round(t)} g`:`${t.toFixed(1).replace(/\.?0+$/,"")} g`}function zs(i,t=""){let e=ue(i);if(e===null)return"\u2014";let n=Number.isInteger(e)?String(e):e.toFixed(3).replace(/\.?0+$/,"");return!t||t==="ea"?n:`${n} ${t}`}function dl(i){let t=ue(i);if(t===null||t<0)return"\u2014";let e=["B","KB","MB","GB"],n=t,s=0;for(;n>=1e3&&s<e.length-1;)n/=1e3,s++;return s===0?`${Math.round(n)} B`:`${n<10?n.toFixed(1):Math.round(n)} ${e[s]}`}function Qi(i){if(i==null||i==="")return"\u2014";let t;return typeof i=="number"?t=new Date(i>1e12?i:i*1e3):t=new Date(String(i)),Number.isNaN(t.getTime())?String(i):t.toLocaleString(void 0,{month:"short",day:"numeric",hour:"numeric",minute:"2-digit"})}function xf(i){if(!i)return"";let t=i.solid||"solid",e=i.pick;if(!e)return t;switch(e.kind){case"plane":return`${t} \xB7 plane`;case"cylinder":return`${t} \xB7 cyl r=${Number(e.r).toFixed(3)} mm`;case"curved":return`${t} \xB7 curved face`;case"circle":return`${t} \xB7 circle \xD8${Number(e.d).toFixed(3)} mm`;case"arc":return`${t} \xB7 arc r=${Number(e.r).toFixed(3)} mm`;case"straight":return`${t} \xB7 edge ${Number(e.length).toFixed(3)} mm`;case"click":return`${t} \xB7 point`;default:return`${t} \xB7 ${e.kind}`}}function oh(i){return{projects:(Array.isArray(i?.projects)?i.projects:[]).filter(n=>n&&(n.project||n.handle)).map(n=>{let s=n.project||n.handle,r=n.counts||{},a=n.standing||{};return{handle:s,id:n.id||s,name:n.name||n.id||s,root:n.root||"",places:Array.isArray(n.places)?n.places:[],problems:Array.isArray(n.problems)?n.problems:[],counts:{parts:Number(r.parts)||0,with_model:Number(r.with_model)||0,with_print:Number(r.with_print)||0,fits:Number(r.fits)||0,rules:Number(r.rules)||0,changes:Number(r.changes)||0,guides:Number(r.guides)||0,files:Number(r.files)||0},standing:{checks:Number(a.checks)||0,pass:Number(a.pass)||0,fail:Number(a.fail)||0,unmeasured:Number(a.unmeasured)||0,measuring:Number(a.measuring)||0,not_measured:Number(a.not_measured)||0,failing:Array.isArray(a.failing)?a.failing:[]}}}),active:i?.active||null,hostName:i?.host_name||i?.hostName||""}}function fl(i){let e=(Array.isArray(i?.sections)?i.sections:[]).map(s=>({title:String(s?.title||"Parts"),items:(Array.isArray(s?.items)?s.items:[]).map(r=>({name:String(r?.name||""),title:String(r?.title||r?.name||""),subtitle:r?.subtitle?String(r.subtitle):"",kind:String(r?.kind||"other").toLowerCase(),views:Array.isArray(r?.views)?r.views.map(String):[],marks:{print:!!r?.marks?.print,failing:!!r?.marks?.failing,assembly:!!r?.marks?.assembly},hasThumb:!!r?.thumb||Array.isArray(r?.views)&&r.views.includes("3d")}))})).filter(s=>s.items.length>0),n=e.flatMap(s=>s.items);return{sections:e,all:n,total:n.length}}function pl(i){if(!i)return{view:"parts"};let t=Array.isArray(i.views)?i.views:[];return t.includes("3d")?{view:"3d",name:i.name}:t.includes("print")?{view:"print",name:i.name}:t.includes("fit")?{view:"fit",name:i.name}:{view:"parts",name:i.name}}function vf(i){if(!i||typeof i!="object")return null;let t=i.slice||{},e="unknown";t.state==="current"||i.stale===!1?e="current":(t.state==="stale"||i.stale===!0)&&(e="stale");let n=i.seconds_source==="recording",s=Math.max(0,ue(i.layers)??ue(i.stated_layers)??0),r=n?null:ue(i.seconds),a=n?null:ue(i.grams),o=Array.isArray(i.filament)?i.filament:[],l=[...new Set(o.map(h=>h?.material).filter(Boolean))],c=Array.isArray(i.features)?i.features:[];return{plate:Number(i.plate)||1,plates:Number(i.plates)||1,layers:s,seconds:r,grams:a,isRecording:n,printer:i.printer||null,nozzle:ue(i.nozzle),slicer:i.slicer||null,slicedAt:i.sliced_at||null,component:i.component||null,materials:l,filaments:o,features:c,freshness:e,verdict:t.verdict||(e==="current"?"Matches the current model":e==="stale"?"Older than the model: slice again":"Could not be compared"),why:t.why||"",said:t.said||"",next:t.next||""}}function lh(i){let t=String(i||"type").toLowerCase();return t==="feature"||t==="type"?"type":t==="layer"||t==="height"?"height":t==="speed"?"speed":t==="filament"?"filament":"type"}function yf(i){if(!i||typeof i!="object")return null;let t=String(i.state||"unmeasured").toLowerCase(),e={fits:{label:"Fits",tone:"good"},tight:{label:"Tight",tone:"warn"},cuts:{label:"Cuts",tone:"bad"},loose:{label:"Loose",tone:"info"},unmeasured:{label:"Unmeasured",tone:"muted"}}[t]||{label:t,tone:"muted"},n="Not specified";if(Array.isArray(i.meant)&&i.meant.length===2){let[s,r]=i.meant;s!=null&&r!==null&&r!==void 0?n=`${Fn(s)} to ${Fn(r)}`:s!=null&&(n=`\u2265 ${Fn(s)}`)}return{state:t,label:e.label,tone:e.tone,leastMm:i.least?ue(i.least.mm):null,meant:Array.isArray(i.meant)?i.meant:null,meantText:n,interferenceMm3:ue(i.interference_mm3)??0,travel:i.travel?{freeMm:ue(i.travel.free_mm),meantMm:ue(i.travel.meant_mm)}:null,pull:Array.isArray(i.pull)?i.pull:null,summary:String(i.summary||""),a:String(i.a||""),b:String(i.b||""),reasons:Array.isArray(i.reasons)?i.reasons.map(String):[],view:i.view||null}}function ch(i,t=!1){if(!i||typeof i!="object")return null;if(t){let p=Array.isArray(i.of)?i.of:[],x=p[0]||{},f=Math.max(1,Number(x.quantity)||1),_=(w,M)=>(Array.isArray(w)?w:[]).map(A=>({id:String(A.id||""),name:String(A.name||A.id||""),kind:String(A.kind||M).toLowerCase(),assembly:!1,quantity:A.quantity===null||A.quantity===void 0?null:Number(A.quantity),unit:String(A.unit||"ea"),usd:null,minutes:null,view:A.id?{view:"parts",name:A.id}:null,printable:!1,usedIn:Array.isArray(A.used_in)?A.used_in.map(C=>C.name||C.id):[]})),y=[..._(i.make,"made"),..._(i.buy,"bought"),..._(i.tools,"tool"),..._(i.other,"other")];return{id:x.id||"",name:x.name||"Assembly",quantity:f,assemblies:p.map(w=>({id:w.id,name:w.name||w.id,model:!1})),rows:y,stock:[],totalUsd:null,unitUsd:null,totalMinutes:null,hourlyRate:null,buildableFromStock:null,shortageCount:0,toBuyCount:y.filter(w=>w.kind==="bought").length,missing:0,unpriced:y.length,partial:!1}}let e=Math.max(1,Number(i.quantity)||1),n=(Array.isArray(i.rows)?i.rows:[]).map(p=>({id:String(p.id||""),name:String(p.name||p.id||""),kind:String(p.kind||"other").toLowerCase(),assembly:!!p.assembly,quantity:p.quantity===null||p.quantity===void 0?null:Number(p.quantity),unit:String(p.unit||"ea"),usd:ue(p.usd),minutes:ue(p.minutes),view:p.view||null,printable:!!p.printable,usedIn:Array.isArray(p.usedIn)?p.usedIn.map(String):[]})),s=(Array.isArray(i.stock)?i.stock:[]).map(p=>({id:String(p.id||""),name:String(p.name||p.id||""),unit:String(p.unit||"ea"),available:ue(p.available),incoming:ue(p.incoming)??0,estimated:!!p.estimated,needed:ue(p.needed),shortage:ue(p.shortage),location:p.location||null,url:p.url||null})),r=ue(i.usd),a=r!==null?r/e:null,o=ue(i.minutes),l=null,c=s.filter(p=>p.needed!==null&&p.needed>0);if(c.length>0&&c.every(p=>p.available!==null)){let p=c.map(f=>{let _=f.needed/e;return _>0?Math.floor(f.available/_):1/0}),x=Math.min(...p);l=Number.isFinite(x)?Math.max(0,x):null}let h=s.filter(p=>p.shortage!==null&&p.shortage>0),d=n.filter(p=>!p.assembly&&p.kind==="bought"),u=d.reduce((p,x)=>x.usd!==null?p+x.usd:p,0),m=d.some(p=>p.usd!==null);return{id:String(i.id||""),name:String(i.name||i.id||"Materials"),quantity:e,assemblies:Array.isArray(i.assemblies)?i.assemblies:[],rows:n,stock:s,totalUsd:r,unitUsd:a,totalMinutes:o,hourlyRate:ue(i.hourlyRate),buildableFromStock:l,shortageCount:h.length,toBuyCount:h.length>0?h.length:d.length,toBuyUsd:m?u:null,missing:Number(i.missing)||0,unpriced:Number(i.unpriced)||0,partial:!!i.partial}}function Vs(i){let t=Array.isArray(i?.checks)?i.checks:[],e={fail:0,measuring:1,unmeasured:2,pass:3},n=t.map(r=>({id:String(r?.id||""),kind:String(r?.kind||"rule"),title:String(r?.title||r?.id||"Check"),state:String(r?.state||"unmeasured").toLowerCase(),measured:r?.measured?String(r.measured):"",meant:r?.meant?String(r.meant):"",reason:r?.reason?String(r.reason):"",next:r?.next?String(r.next):"",at:r?.at??null,evidence:r?.evidence??null,view:r?.view||null,evidenceView:r?.evidence_view||null})).sort((r,a)=>(e[r.state]??9)-(e[a.state]??9)),s={total:n.length,pass:0,fail:0,measuring:0,unmeasured:0};for(let r of n)r.state==="pass"?s.pass++:r.state==="fail"?s.fail++:r.state==="measuring"?s.measuring++:s.unmeasured++;return{checks:n,counts:s}}function hh(i){let t=(Array.isArray(i?.changes)?i.changes:[]).map(n=>{let s=(Array.isArray(n?.pairs)?n.pairs:[]).map((a,o)=>({label:String(a?.label||`Pair ${o+1}`),number:a?.number??o+1,caption:a?.caption?String(a.caption):"",before:a?.before?nh(a.before):null,after:a?.after?nh(a.after):null})),r=(Array.isArray(n?.pictures)?n.pictures:[]).map(nh).filter(Boolean);return{id:String(n?.id||""),title:String(n?.title||n?.id||"Change"),date:n?.date?String(n.date):"",commit:n?.commit?String(n.commit):"",parts:Array.isArray(n?.parts)?n.parts.map(String):[],body:n?.body?String(n.body):"",pairs:s,pictures:r,view:n?.view||{view:"change",name:n?.id}}}),e=(Array.isArray(i?.on_disk)?i.on_disk:[]).map(n=>({file:String(n?.file||""),name:n?.name?String(n.name):String(n?.file||""),modified:n?.modified??null,previous:!!n?.previous}));return{changes:t,onDisk:e}}function nh(i){try{return uf(i)}catch{return null}}function bf(i){let t=(Array.isArray(i?.guides)?i.guides:[]).map(s=>({name:String(s?.name||""),title:String(s?.title||s?.name||"Guide"),summary:s?.summary?String(s.summary):"",pages:ue(s?.pages),section:String(s?.section||"Guides"),parts:Array.isArray(s?.parts)?s.parts.map(String):[],modified:s?.modified??null,view:s?.view||{view:"guide",name:s?.name}})),e=new Map;for(let s of t)e.has(s.section)||e.set(s.section,[]),e.get(s.section).push(s);let n=[...e.entries()].map(([s,r])=>({title:s,items:r}));return{guides:t,shelves:n,total:t.length}}var ul=class{constructor(t,e=140){this.tunnel=t,this.maxEntries=e,this.urls=new Map,this.inflight=new Map}async getUrl(t,{force:e=!1,fallbackType:n="application/octet-stream"}={}){if(!e&&this.urls.has(t)){let r=this.urls.get(t);return this.urls.delete(t),this.urls.set(t,r),r}if(e&&this.urls.has(t)&&this.revoke(t),this.inflight.has(t))return this.inflight.get(t);let s=(async()=>{try{let r=await this.tunnel.getAsset(t),a=r.bytes instanceof Uint8Array?r.bytes:new Uint8Array(r.bytes||[]),o=r.contentType||n,l=new Blob([a],{type:o}),h={url:URL.createObjectURL(l),contentType:o,etag:r.etag||"",size:a.length};return this.#u(t,h),h}finally{this.inflight.delete(t)}})();return this.inflight.set(t,s),s}#u(t,e){for(this.urls.has(t)&&this.revoke(t),this.urls.set(t,e);this.urls.size>this.maxEntries;){let n=this.urls.keys().next().value;this.revoke(n)}}revoke(t){let e=this.urls.get(t);if(e){try{URL.revokeObjectURL(e.url)}catch{}this.urls.delete(t)}}invalidatePrefix(t){for(let e of[...this.urls.keys()])e.startsWith(t)&&this.revoke(e)}clear(){for(let t of[...this.urls.keys()])this.revoke(t);this.inflight.clear()}};function g(i,t=null,...e){let n=document.createElement(i);if(t){for(let[s,r]of Object.entries(t))if(!(r==null||r===!1))if(s==="class"||s==="className")n.className=String(r);else if(s==="style"&&typeof r=="object")Object.assign(n.style,r);else if(s==="dataset"&&typeof r=="object")for(let[a,o]of Object.entries(r))o!=null&&(n.dataset[a]=String(o));else s.startsWith("on")&&typeof r=="function"?n.addEventListener(s.slice(2).toLowerCase(),r):s==="checked"||s==="disabled"||s==="selected"||s==="value"||s==="readOnly"?n[s]=r:r===!0?n.setAttribute(s,""):n.setAttribute(s,String(r))}for(let s of e.flat(1/0))s==null||s===!1||(s instanceof Node?n.appendChild(s):n.appendChild(document.createTextNode(String(s))));return n}function Et(i){for(;i.firstChild;)i.removeChild(i.firstChild);return i}function uh(i=20){let t="http://www.w3.org/2000/svg",e=document.createElementNS(t,"svg");e.setAttribute("viewBox","0 0 100 100"),e.setAttribute("width",String(i)),e.setAttribute("height",String(i)),e.setAttribute("aria-hidden","true"),e.classList.add("bc-mark");let n=(s,r)=>{let a=document.createElementNS(t,s);for(let[o,l]of Object.entries(r))a.setAttribute(o,l);e.appendChild(a)};return n("path",{fill:"#ffb364",d:"M45 3Q50 .5 55 3L92 21Q96 23 96 28V38L50 59 4 38V28Q4 23 8 21Z"}),n("ellipse",{fill:"#093e4d",cx:"50",cy:"23.5",rx:"14.5",ry:"7.3"}),n("path",{fill:"#00847e",d:"M4.85 24.35L50 46H51V97.9L50 98Q48 98 45 96.5L8 78.5Q4 76.5 4 72V28Q4 25.7 4.85 24.35"}),n("path",{fill:"#093e4d",d:"M95.15 24.35L50 46V98Q52 98 55 96.5L92 78.5Q96 76.5 96 72V28Q96 25.7 95.15 24.35"}),n("path",{fill:"white",stroke:"white","stroke-width":"2.1","stroke-linejoin":"round",d:"M13 39L41 59L29 60L36 75L30 78L23 63L16 72Z"}),n("path",{fill:"none",stroke:"#abfff4","stroke-width":"6","stroke-linecap":"round","stroke-linejoin":"round",d:"M60 54L70 63L60 74M74 71L86 69"}),e}var Sf={cube:"M12 2.5L20 7v10l-8 4.5L4 17V7l8-4.5Zm0 0v9m0 0l8-4.5m-8 4.5L4 7",grid:"M4 4h6.5v6.5H4V4Zm9.5 0H20v6.5h-6.5V4ZM4 13.5h6.5V20H4v-6.5Zm9.5 0H20V20h-6.5v-6.5Z",layers:"M12 3l9 4.5-9 4.5-9-4.5L12 3Zm-9 9l9 4.5 9-4.5M3 16.5L12 21l9-4.5",fit:"M4 9V5h4M20 9V5h-4M4 15v4h4M20 15v4h-4M9 12h6M12 9v6",bom:"M9 6h11M9 12h11M9 18h11M4 6h.01M4 12h.01M4 18h.01",check:"M9 12l2 2 4-4m6 2a9 9 0 11-18 0 9 9 0 0118 0Z",changes:"M8 7h12m0 0l-3.5-3.5M20 7l-3.5 3.5M16 17H4m0 0l3.5-3.5M4 17l3.5 3.5",guide:"M5 4.5A2.5 2.5 0 017.5 2H19v18H7.5A2.5 2.5 0 005 22V4.5Zm0 0V20m0-2.5A2.5 2.5 0 017.5 15H19",inspector:"M4 4h16v16H4V4Zm10 0v16",sidebar:"M4 4h16v16H4V4Zm6 0v16",mac:"M3 5.5A1.5 1.5 0 014.5 4h15A1.5 1.5 0 0121 5.5v9A1.5 1.5 0 0119.5 16h-15A1.5 1.5 0 013 14.5v-9ZM8 20h8m-4-4v4",external:"M14 4h6v6M10 14L20 4M18 13v5a2 2 0 01-2 2H6a2 2 0 01-2-2V8a2 2 0 012-2h5",sun:"M12 4V2m0 20v-2m8-8h2M2 12h2m13.66-5.66l1.41-1.41M4.93 19.07l1.41-1.41m0-11.32L4.93 4.93m14.14 14.14l-1.41-1.41M16 12a4 4 0 11-8 0 4 4 0 018 0Z",moon:"M20.35 15.35A8.5 8.5 0 118.65 3.65 7 7 0 0020.35 15.35Z",settings:"M12 15a3 3 0 100-6 3 3 0 000 6Zm7.4-2a1.7 1.7 0 00.34 1.87l.06.06a2 2 0 01-2.83 2.83l-.06-.06a1.7 1.7 0 00-1.87-.34 1.7 1.7 0 00-1 1.55V19a2 2 0 01-4 0v-.09a1.7 1.7 0 00-1.08-1.55 1.7 1.7 0 00-1.87.34l-.06.06a2 2 0 01-2.83-2.83l.06-.06a1.7 1.7 0 00.34-1.87 1.7 1.7 0 00-1.55-1H5a2 2 0 010-4h.09a1.7 1.7 0 001.55-1.08 1.7 1.7 0 00-.34-1.87l-.06-.06a2 2 0 012.83-2.83l.06.06a1.7 1.7 0 001.87.34H11a1.7 1.7 0 001-1.55V5a2 2 0 014 0v.09a1.7 1.7 0 001 1.55 1.7 1.7 0 001.87-.34l.06-.06a2 2 0 012.83 2.83l-.06.06a1.7 1.7 0 00-.34 1.87V11c.26.6.86 1 1.55 1H19a2 2 0 010 4h-.09c-.69 0-1.29.4-1.55 1Z",search:"M21 21l-4.35-4.35M17 10.5a6.5 6.5 0 11-13 0 6.5 6.5 0 0113 0Z",copy:"M8 8V5a2 2 0 012-2h9a2 2 0 012 2v9a2 2 0 01-2 2h-3M5 8h9a2 2 0 012 2v9a2 2 0 01-2 2H5a2 2 0 01-2-2v-9a2 2 0 012-2Z",refresh:"M4 12a8 8 0 0113.66-5.66L20 8.5M20 4v4.5h-4.5M20 12a8 8 0 01-13.66 5.66L4 15.5M4 20v-4.5h4.5",eye:"M2.5 12S6 6 12 6s9.5 6 9.5 6-3.5 6-9.5 6-9.5-6-9.5-6Zm9.5 2.5a2.5 2.5 0 100-5 2.5 2.5 0 000 5Z",eyeOff:"M3 3l18 18M10.6 10.6a2.5 2.5 0 003.5 3.5M6.7 6.7C4.5 8.2 3 10.5 2.5 12c1.2 2.4 4.7 6 9.5 6 1.7 0 3.3-.4 4.7-1.1M9.9 6.2A9.7 9.7 0 0112 6c4.8 0 8.3 3.6 9.5 6-.5 1-1.5 2.4-2.9 3.6",xray:"M12 3l8 4.5v9L12 21l-8-4.5v-9L12 3Zm0 4.5v9m-4-6.75l8 4.5m0-4.5l-8 4.5",pick:"M12 3v4m0 10v4M3 12h4m10 0h4M12 12m-3 0a3 3 0 106 0 3 3 0 10-6 0",orbit:"M12 21a9 9 0 100-18 9 9 0 000 18Zm-9-9h18M12 3c2.5 2.6 3.8 5.6 3.8 9s-1.3 6.4-3.8 9c-2.5-2.6-3.8-5.6-3.8-9s1.3-6.4 3.8-9Z",frame:"M4 8V5a1 1 0 011-1h3m8 0h3a1 1 0 011 1v3m0 8v3a1 1 0 01-1 1h-3M8 20H5a1 1 0 01-1-1v-3",more:"M5 12h.01M12 12h.01M19 12h.01",close:"M6 6l12 12M18 6L6 18",chevronDown:"M6 9l6 6 6-6",chevronRight:"M9 6l6 6-6 6",download:"M12 4v11m0 0l-4-4m4 4l4-4M4 17v2a1 1 0 001 1h14a1 1 0 001-1v-2",share:"M12 15V4m0 0l-4 4m4-4l4 4M5 12v7a1 1 0 001 1h12a1 1 0 001-1v-7",warning:"M12 9v4m0 4h.01M10.3 3.9L2.5 17.5A1.8 1.8 0 004.1 20h15.8a1.8 1.8 0 001.6-2.5L13.7 3.9a1.8 1.8 0 00-3.4 0Z",play:"M8 5v14l11-7L8 5Z",sparkles:"M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8L12 3Z",sliders:"M4 7h10m4 0h2M14 5v4M4 17h4m4 0h8M8 15v4M4 12h14m2 0h0M18 10v4"};function wt(i,t=16,e=""){let n="http://www.w3.org/2000/svg",s=document.createElementNS(n,"svg");s.setAttribute("viewBox","0 0 24 24"),s.setAttribute("width",String(t)),s.setAttribute("height",String(t)),s.setAttribute("fill","none"),s.setAttribute("stroke","currentColor"),s.setAttribute("stroke-width","1.8"),s.setAttribute("stroke-linecap","round"),s.setAttribute("stroke-linejoin","round"),s.setAttribute("aria-hidden","true"),e&&s.setAttribute("class",e);let r=Sf[i]||Sf.cube,a=document.createElementNS(n,"path");return a.setAttribute("d",r),s.appendChild(a),s}async function ml(i){let t=String(i??"");if(!t)return!1;try{if(navigator.clipboard?.writeText)return await navigator.clipboard.writeText(t),!0}catch{}try{let e=document.createElement("textarea");e.value=t,e.setAttribute("readonly",""),e.style.position="fixed",e.style.opacity="0",e.style.left="-9999px",document.body.appendChild(e),e.select();let n=document.execCommand("copy");return document.body.removeChild(e),n}catch{return!1}}function Mf(i){let t=g("div",{class:"bc-toasts","aria-live":"polite",role:"status"});return i.appendChild(t),function(n,s="default",r=2400){let a=g("div",{class:`bc-toast bc-toast--${s}`},n);t.appendChild(a),requestAnimationFrame(()=>a.classList.add("is-visible"));let o=setTimeout(()=>{a.classList.remove("is-visible"),setTimeout(()=>a.remove(),220)},r);a.addEventListener("click",()=>{clearTimeout(o),a.remove()})}}var zv=[1,5,10],Vv=[{id:"all",label:"All Parts"},{id:"make",label:"Make"},{id:"buy",label:"Buy"},{id:"stock",label:"Stock & Shortages"},{id:"tools",label:"Tools"}];function wf(i){let t=g("section",{class:"bc-workspace bc-bom","aria-label":"Materials and Bill of Materials"}),e=null,n=null,s=1,r="all",a=null,o=0,l=g("select",{class:"bc-select","aria-label":"Choose assembly",onChange:()=>{n=l.value||null,b()}}),c=g("input",{class:"bc-qty-input bc-num",type:"number",min:"1",max:"100000",value:"1",inputmode:"numeric","aria-label":"Build quantity",onChange:()=>_(Number(c.value)||1)}),h=g("button",{class:"bc-step-btn",type:"button","aria-label":"Decrease quantity",onClick:()=>_(Math.max(1,s-1))},"\u2212"),d=g("button",{class:"bc-step-btn",type:"button","aria-label":"Increase quantity",onClick:()=>_(Math.min(1e5,s+1))},"+"),u=g("div",{class:"bc-qty-chips"}),m=g("div",{class:"bc-qty-controls"},g("div",{class:"bc-stepper"},h,c,d),u),p=g("div",{class:"bc-ws-header"},g("div",{class:"bc-ws-title-row"},g("h1",{class:"bc-ws-title"},"Materials"),g("div",{class:"bc-ws-actions"},l)),m),x=g("div",{class:"bc-ws-scroll bc-bom-body"});t.append(p,x);function f(){Et(u);for(let E of zv)u.appendChild(g("button",{class:`bc-pill-tab bc-num ${s===E?"is-active":""}`,type:"button",onClick:()=>_(E)},`${E}\xD7`))}function _(E){let P=Math.max(1,Math.min(1e5,Math.round(Number(E)||1)));s=P,c.value=String(P),f(),b()}function y(){Et(l);let E=a?.assemblies||[];for(let P of E)l.appendChild(g("option",{value:P.id,selected:P.id===(n||a?.id)},P.name||P.id));l.classList.toggle("hidden",E.length<=1)}function w(){if(Et(x),!a){x.appendChild(g("div",{class:"bc-empty-state"},wt("bom",28,"bc-empty-icon"),g("h2",null,"No bill of materials"),g("p",null,"This project does not declare an assembly with a bill of materials yet.")));return}let E=g("div",{class:"bc-kpi-grid bc-kpi-grid--5"},v("Unit Cost",a.unitUsd!==null?ks(a.unitUsd):"\u2014","Per unit"),v("Build Total",a.totalUsd!==null?ks(a.totalUsd):"\u2014",`For ${a.quantity}\xD7 ${a.name}`),v("Labor Time",a.totalMinutes!==null?rh(a.totalMinutes):"\u2014",a.hourlyRate?`${ks(a.hourlyRate)}/hr`:"Estimated build time"),v("From Stock",a.buildableFromStock!==null?`${a.buildableFromStock}\xD7`:"\u2014",a.stock.length?"Buildable on hand":"No stock ledger"),v(a.shortageCount>0?"Shortages":"To Buy",a.shortageCount>0?`${a.shortageCount} item${a.shortageCount===1?"":"s"}`:`${a.toBuyCount} item${a.toBuyCount===1?"":"s"}`,a.toBuyUsd!==null?ks(a.toBuyUsd):a.shortageCount>0?"Needs reorder":"Bought parts",a.shortageCount>0?"bad":"default")),P=g("div",{class:"bc-pill-strip",role:"tablist","aria-label":"Materials categories"});for(let F of Vv){let L=M(F.id);F.id==="stock"&&a.stock.length===0||P.appendChild(g("button",{class:`bc-pill-tab ${r===F.id?"is-active":""}`,type:"button",role:"tab","aria-selected":String(r===F.id),onClick:()=>{r=F.id,w()}},F.label,g("span",{class:"bc-tab-count bc-num"},String(L))))}let I=g("div",{class:"bc-card"},A());x.append(E,P,I)}function M(E){if(!a)return 0;switch(E){case"all":return a.rows.length;case"make":return a.rows.filter(P=>P.kind==="made").length;case"buy":return a.rows.filter(P=>P.kind==="bought").length;case"tools":return a.rows.filter(P=>P.kind==="tool").length;case"stock":return a.stock.length;default:return 0}}function A(){if(r==="stock")return C();let E=a.rows;if(r==="make"?E=E.filter(F=>F.kind==="made"):r==="buy"?E=E.filter(F=>F.kind==="bought"):r==="tools"&&(E=E.filter(F=>F.kind==="tool")),!E.length)return g("div",{class:"bc-muted-empty bc-pad"},"No parts in this category.");let P=a.totalUsd!==null,I=a.totalMinutes!==null;return g("div",{class:"bc-table-wrap"},g("table",{class:"bc-table bc-table--interactive"},g("thead",null,g("tr",null,g("th",null,"Part"),g("th",null,"Kind"),g("th",{class:"is-num"},"Qty"),P?g("th",{class:"is-num"},"Cost"):null,I?g("th",{class:"is-num"},"Labor"):null)),g("tbody",null,...E.map(F=>g("tr",{class:F.view?"is-clickable":"",onClick:()=>{F.view&&i.navigate(F.view)}},g("td",null,g("div",{class:"bc-cell-main"},F.name),g("div",{class:"bc-cell-sub bc-mono"},F.id)),g("td",null,g("span",{class:`bc-kind-pill bc-kind--${F.kind}`},F.kind)),g("td",{class:"is-num bc-num"},F.quantity!==null?zs(F.quantity,F.unit):"\u2014"),P?g("td",{class:"is-num bc-num"},F.usd!==null?ks(F.usd):"\u2014"):null,I?g("td",{class:"is-num bc-num"},F.minutes!==null?rh(F.minutes):"\u2014"):null)))))}function C(){let E=[...a.stock].sort((P,I)=>{let F=P.shortage!==null&&P.shortage>0?0:1,L=I.shortage!==null&&I.shortage>0?0:1;return F!==L?F-L:P.name.localeCompare(I.name)});return E.length?g("div",{class:"bc-table-wrap"},g("table",{class:"bc-table"},g("thead",null,g("tr",null,g("th",null,"Resource"),g("th",{class:"is-num"},"On Hand"),g("th",{class:"is-num"},"Needed"),g("th",{class:"is-num"},"Shortage"),g("th",{class:"is-num"},"On Order"))),g("tbody",null,...E.map(P=>{let I=P.shortage!==null&&P.shortage>0,F=P.available===null;return g("tr",{class:I?"is-shortage":F?"is-unknown-stock":""},g("td",null,g("div",{class:"bc-cell-main"},P.name),g("div",{class:"bc-cell-sub"},P.estimated?g("span",{class:"bc-tag-warn"},"Estimated"):null,P.location?g("span",null,P.location):null,P.url?g("a",{href:P.url,target:"_blank",rel:"noopener noreferrer",class:"bc-ext-link"},"Order \u2197"):null)),g("td",{class:"is-num bc-num"},P.available!==null?zs(P.available,P.unit):"Unknown"),g("td",{class:"is-num bc-num"},P.needed!==null?zs(P.needed,P.unit):"\u2014"),g("td",{class:`is-num bc-num ${I?"bc-text-bad":""}`},I?`\u2212${zs(P.shortage,P.unit)}`:P.needed!==null&&!F?"OK":"\u2014"),g("td",{class:"is-num bc-num"},P.incoming>0?`+${zs(P.incoming,P.unit)}`:"\u2014"))})))):g("div",{class:"bc-muted-empty bc-pad"},"No stock records found.")}function v(E,P,I="",F="default"){return g("div",{class:`bc-kpi bc-kpi--${F}`},g("div",{class:"bc-kpi-label"},E),g("div",{class:"bc-kpi-value bc-num"},P),I?g("div",{class:"bc-kpi-sub"},I):null)}async function b(){if(!e){a=null,y(),w();return}let E=++o;Et(x),x.appendChild(g("div",{class:"bc-loading-row"},g("div",{class:"bc-spinner"}),"Calculating build plan\u2026"));let P=ce({project:e,name:n,quantity:s});try{let I=await i.tunnel.call("build.plan",P);if(E!==o)return;a=ch(I,!1),a?.id&&(n=a.id),y(),w()}catch{try{let I=await i.tunnel.call("bom",P);if(E!==o)return;a=ch(I,!0),a?.id&&(n=a.id),y(),w()}catch(I){if(E!==o)return;a=null,y(),Et(x),x.appendChild(g("div",{class:"bc-empty-state"},wt("bom",28,"bc-empty-icon"),g("h2",null,"No bill of materials"),g("p",null,String(I?.message||I))))}}}async function D(E,P={}){e=E,n=P.name||n||null,s=Math.max(1,Number(P.quantity)||s||1),c.value=String(s),f(),await b()}return{el:t,load:D}}function Ef(i){let t=g("section",{class:"bc-workspace bc-changes","aria-label":"Changes"}),e=null,n=[],s=[],r=null,a="wipe",o=g("div",{class:"bc-ws-header"},g("div",{class:"bc-ws-title-row"},g("h1",{class:"bc-ws-title"},"Changes"))),l=g("div",{class:"bc-ws-scroll bc-changes-body"});t.append(o,l);function c(){if(Et(l),!n.length&&!s.length){l.appendChild(g("div",{class:"bc-empty-state"},wt("changes",28,"bc-empty-icon"),g("h2",null,"No changes recorded"),g("p",null,"Modified models on disk and recorded before/after design changes appear here.")));return}if(s.length>0){let y=g("div",{class:"bc-disk-list"});for(let w of s)y.appendChild(h(w));l.appendChild(g("section",{class:"bc-section-block"},g("header",{class:"bc-section-head"},g("h2",null,"Modified on Disk"),g("span",{class:"bc-section-count bc-num"},String(s.length))),y))}if(n.length>0){let y=g("div",{class:"bc-pill-strip"});for(let M of n)y.appendChild(g("button",{class:`bc-pill-tab ${r?.id===M.id?"is-active":""}`,type:"button",onClick:()=>f(M.id)},M.title,M.date?g("span",{class:"bc-tab-count bc-num"},M.date.slice(0,10)):null));let w=g("div",{class:"bc-change-detail"});r&&w.appendChild(m(r)),l.appendChild(g("section",{class:"bc-section-block"},g("header",{class:"bc-section-head"},g("h2",null,"Recorded Changes"),g("span",{class:"bc-section-count bc-num"},String(n.length))),y,w))}}function h(y){let w=g("div",{class:"bc-disk-diff hidden"}),M=!1,A=g("button",{class:"bc-btn bc-btn--sm",type:"button",disabled:!y.previous,title:y.previous?"Compute solid-by-solid difference":"No earlier snapshot kept yet",onClick:async()=>{if(!w.classList.contains("hidden")&&M){w.classList.add("hidden");return}if(w.classList.remove("hidden"),!M){Et(w),w.appendChild(g("div",{class:"bc-loading-row"},g("div",{class:"bc-spinner"}),"Comparing against previous version\u2026"));try{let C=y.name||y.file,v=await i.tunnel.call("compare.summary",ce({project:e,name:C}));M=!0,d(w,v,C)}catch(C){Et(w),w.appendChild(g("p",{class:"bc-text-bad"},String(C?.message||C)))}}}},y.previous?"Compare Diff":"No Prior Snapshot");return g("div",{class:"bc-card bc-disk-card"},g("div",{class:"bc-disk-row"},g("div",null,g("div",{class:"bc-cell-main"},y.name||y.file),g("div",{class:"bc-cell-sub bc-mono"},y.file,y.modified?` \xB7 ${Qi(y.modified)}`:"")),g("div",{class:"bc-ws-actions"},A,g("button",{class:"bc-btn bc-btn--primary bc-btn--sm",type:"button",onClick:()=>i.navigate({view:"3d",name:y.name||y.file})},"Open 3D"))),w)}function d(y,w,M){Et(y);let A=w?.summary||{},C=g("div",{class:"bc-kpi-grid"},u("Changed",String(A.changed||0)),u("Added",String(A.added||0)),u("Removed",String(A.removed||0)),u("Moved",String(A.moved||0))),v=[];A.added_mm3!==null&&A.added_mm3!==void 0&&v.push(`Added ${Xr(A.added_mm3)}`),A.removed_mm3!==null&&A.removed_mm3!==void 0&&v.push(`Removed ${Xr(A.removed_mm3)}`),A.moved_mm>0&&v.push(`Max shift ${Fn(A.moved_mm,2)}`);let b=g("div",{class:"bc-render-stage bc-render-stage--compact"}),D=g("img",{class:"bc-render-img",alt:`Difference render for ${M}`}),E=g("div",{class:"bc-render-busy"},g("div",{class:"bc-spinner"}),"Rendering Metal diff\u2026");b.append(D,E);let P=w?.view||{view:"3d",name:M,compare:"difference"};i.assets.getUrl(Li(e,P,900,620),{fallbackType:"image/png"}).then(I=>{D.src=I.url,D.classList.add("is-loaded"),E.classList.add("hidden")}).catch(()=>{E.textContent="Diff render unavailable."}),y.append(w?.words?g("p",{class:"bc-compare-words"},w.words):null,C,v.length?g("div",{class:"bc-compare-deltas bc-num"},v.join(" \xB7 ")):null,b,g("div",{class:"bc-fit-legend"},g("span",{class:"bc-legend-item"},g("span",{class:"bc-legend-dot",style:{background:"#38BDF8"}}),"Added surface"),g("span",{class:"bc-legend-item"},g("span",{class:"bc-legend-dot",style:{background:"#FB7C45"}}),"Removed surface")))}function u(y,w){return g("div",{class:"bc-kpi bc-kpi--compact"},g("div",{class:"bc-kpi-label"},y),g("div",{class:"bc-kpi-value bc-num"},w))}function m(y){let w=g("div",{class:"bc-seg bc-seg--inline",role:"group","aria-label":"Comparison mode"},...[{id:"wipe",label:"Wipe"},{id:"side",label:"Side by Side"},{id:"flip",label:"Flip"}].map(v=>g("button",{class:`bc-seg-btn ${a===v.id?"is-active":""}`,type:"button",onClick:()=>{a=v.id,c()}},v.label))),M=y.parts.length?g("div",{class:"bc-chip-row"},...y.parts.map(v=>g("button",{class:"bc-chip-btn bc-mono",type:"button",onClick:()=>i.navigate({view:"3d",name:v})},v))):null,A=g("div",{class:"bc-pairs-stack"}),C=y.pairs.length?y.pairs:p(y.pictures);if(!C.length)A.appendChild(g("div",{class:"bc-muted-empty bc-pad"},"No before/after pictures in this change."));else for(let v of C)A.appendChild(x(y.id,v));return g("div",{class:"bc-card bc-change-card"},g("div",{class:"bc-card-toolbar"},g("div",null,g("div",{class:"bc-card-title"},y.title),g("div",{class:"bc-cell-sub bc-num"},[y.date,y.commit?`commit ${y.commit.slice(0,8)}`:null].filter(Boolean).join(" \xB7 "))),C.length?w:null),y.body?g("p",{class:"bc-change-body"},y.body):null,M,A)}function p(y){let w=new Map;for(let M of y||[]){let A=/^(.*)-(before|after)\.[^.]+$/i.exec(M);if(!A)continue;let C=A[1],v=A[2].toLowerCase();w.has(C)||w.set(C,{label:C,caption:"",before:null,after:null}),w.get(C)[v]=M}return[...w.values()]}function x(y,w){let M=g("img",{class:"bc-ba-img",alt:`${w.label} before`}),A=g("img",{class:"bc-ba-img",alt:`${w.label} after`}),C=(b,D)=>{b&&i.assets.getUrl(gf(e,y,b),{fallbackType:"image/png"}).then(E=>{D.src=E.url,D.classList.add("is-loaded")}).catch(()=>{})};C(w.before,M),C(w.after,A);let v;if(a==="side"||!w.before||!w.after)v=g("div",{class:"bc-ba-side"},w.before?g("figure",{class:"bc-ba-fig"},M,g("figcaption",null,"Before")):null,w.after?g("figure",{class:"bc-ba-fig"},A,g("figcaption",null,"After")):null);else if(a==="flip"){let b=!1,D=g("span",{class:"bc-glass bc-ba-badge"},"After (tap or hold to flip)"),E=g("div",{class:"bc-ba-flip"},A,M,D);M.style.opacity="0";let P=I=>{b=I,M.style.opacity=I?"1":"0",D.textContent=I?"Before":"After (tap or hold to flip)"};E.addEventListener("pointerdown",()=>P(!0)),E.addEventListener("pointerup",()=>P(!1)),E.addEventListener("pointerleave",()=>{b&&P(!1)}),v=E}else{let b=50,D=g("div",{class:"bc-ba-clip"},M),E=g("div",{class:"bc-ba-handle","aria-hidden":"true"},g("span",{class:"bc-ba-knob"},"\u2194")),P=g("input",{class:"bc-ba-range",type:"range",min:"0",max:"100",value:"50","aria-label":`Wipe comparison for ${w.label}`}),I=F=>{b=Math.max(0,Math.min(100,Number(F))),D.style.clipPath=`inset(0 ${100-b}% 0 0)`,E.style.left=`${b}%`};P.addEventListener("input",()=>I(P.value)),I(50),v=g("div",{class:"bc-ba-wipe"},A,D,E,g("span",{class:"bc-glass bc-ba-tag bc-ba-tag--left"},"Before"),g("span",{class:"bc-glass bc-ba-tag bc-ba-tag--right"},"After"),P)}return g("div",{class:"bc-pair-block"},g("div",{class:"bc-pair-head"},g("strong",null,w.label),w.caption?g("span",{class:"bc-soft"},w.caption):null),v)}async function f(y){if(!e||!y)return;let w=n.find(M=>M.id===y);w&&(r=w),c();try{let M=await i.tunnel.call("change.get",ce({project:e,id:y})),A=hh({changes:[M],on_disk:[]}).changes[0];A&&(r=A,c())}catch{}}async function _(y,w={}){if(e=y,!y){n=[],s=[],r=null,c();return}Et(l),l.appendChild(g("div",{class:"bc-loading-row"},g("div",{class:"bc-spinner"}),"Loading changes\u2026"));try{let M=await i.tunnel.call("changes.list",ce({project:y})),A=hh(M);n=A.changes,s=A.onDisk;let C=w.name||r?.id||n[0]?.id||null;r=n.find(v=>v.id===C)||n[0]||null,c(),r&&f(r.id)}catch(M){Et(l),l.appendChild(g("div",{class:"bc-empty-state is-error"},g("h2",null,"Could not load changes"),g("p",null,String(M?.message||M))))}}return{el:t,load:_}}var Af={fail:{label:"Fail",tone:"bad"},measuring:{label:"Measuring",tone:"warn"},unmeasured:{label:"Unmeasured",tone:"muted"},pass:{label:"Pass",tone:"good"}};function Tf(i){let t=g("section",{class:"bc-workspace bc-checks","aria-label":"Checks"}),e=null,n={checks:[],counts:{total:0,pass:0,fail:0,measuring:0,unmeasured:0}},s="all",r=!1,a=g("button",{class:"bc-btn bc-btn--primary bc-btn--sm",type:"button",onClick:()=>u(null)},wt("refresh",14),"Run All Checks"),o=g("div",{class:"bc-pill-strip",role:"tablist","aria-label":"Filter checks by status"}),l=g("div",{class:"bc-ws-header"},g("div",{class:"bc-ws-title-row"},g("h1",{class:"bc-ws-title"},"Checks"),g("div",{class:"bc-ws-actions"},a)),o),c=g("div",{class:"bc-ws-scroll bc-checks-body"});t.append(l,c);function h(){Et(o);let p=n.counts,x=[{id:"all",label:"All",count:p.total,tone:"default"},{id:"fail",label:"Fail",count:p.fail,tone:"bad"},{id:"measuring",label:"Measuring",count:p.measuring,tone:"warn"},{id:"unmeasured",label:"Unmeasured",count:p.unmeasured,tone:"muted"},{id:"pass",label:"Pass",count:p.pass,tone:"good"}];for(let f of x)f.id!=="all"&&f.count===0&&s!==f.id||o.appendChild(g("button",{class:`bc-pill-tab ${s===f.id?"is-active":""}`,type:"button",role:"tab","aria-selected":String(s===f.id),onClick:()=>{s=f.id,h(),d()}},f.id!=="all"?g("span",{class:`bc-dot bc-dot--${f.tone}`}):null,f.label,g("span",{class:"bc-tab-count bc-num"},String(f.count))))}function d(){Et(c);let p=n.checks.filter(f=>s==="all"||f.state===s);if(!p.length){c.appendChild(g("div",{class:"bc-empty-state"},wt("check",28,"bc-empty-icon"),g("h2",null,n.checks.length?"No checks in this status":"No checks defined"),g("p",null,n.checks.length?"Switch the status filter above to see the rest of your checks.":"Add rules, fits, or sliced prints to this project to run automated checks.")));return}let x=g("div",{class:"bc-check-list"});for(let f of p){let _=Af[f.state]||Af.unmeasured,y=Array.isArray(f.evidence)&&f.evidence.every(M=>typeof M=="string")?f.evidence:[],w=g("article",{class:`bc-check-card bc-check-card--${_.tone}`},g("div",{class:"bc-check-head"},g("div",{class:"bc-check-title-wrap"},g("span",{class:`bc-status-badge bc-status-badge--${_.tone}`},_.label),g("h2",{class:"bc-check-title"},f.title),g("span",{class:"bc-kind-pill"},f.kind)),g("div",{class:"bc-check-actions"},f.evidenceView?g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:()=>i.navigate(f.evidenceView)},"Inspect",wt("chevronRight",13)):null,g("button",{class:"bc-icon-btn bc-icon-btn--sm",type:"button",title:"Re-run this check",disabled:r,onClick:()=>u(f.id)},wt("refresh",14)))),g("div",{class:"bc-check-body"},f.measured?g("div",{class:"bc-check-measured"},f.measured):null,f.meant?g("div",{class:"bc-check-meant"},`Expected: ${f.meant}`):null,f.reason?g("div",{class:"bc-check-reason"},f.reason):null,f.next?g("div",{class:"bc-check-next"},f.next):null,y.length?g("ul",{class:"bc-reasons-list"},...y.slice(0,6).map(M=>g("li",null,M)),y.length>6?g("li",{class:"bc-soft"},`\u2026and ${y.length-6} more`):null):null),f.at?g("div",{class:"bc-check-foot bc-num"},`Measured ${Qi(f.at)}`):null);x.appendChild(w)}c.appendChild(x)}async function u(p){if(!(!e||r)){r=!0,a.disabled=!0,a.textContent=p?"Running\u2026":"Running all\u2026";try{let x=await i.tunnel.call("check.run",ce({project:e,id:p}));p?await m(e,{force:!0}):(n=Vs(x),i.onChecksUpdated?.(n),h(),d()),i.toast(p?"Check updated":"All checks complete","good")}catch(x){i.toast(`Check run failed: ${x?.message||x}`,"bad")}finally{r=!1,a.disabled=!1,Et(a),a.append(wt("refresh",14),"Run All Checks")}}}async function m(p,{checksData:x=null,force:f=!1}={}){if(e=p,!p){n={checks:[],counts:{total:0,pass:0,fail:0,measuring:0,unmeasured:0}},h(),d();return}if(x&&!f){n=x,h(),d();return}Et(c),c.appendChild(g("div",{class:"bc-loading-row"},g("div",{class:"bc-spinner"}),"Loading checks\u2026"));try{let _=await i.tunnel.call("checks.list",ce({project:p}));n=Vs(_),i.onChecksUpdated?.(n),h(),d()}catch(_){Et(c),c.appendChild(g("div",{class:"bc-empty-state is-error"},g("h2",null,"Could not load checks"),g("p",null,String(_?.message||_))))}}return{el:t,load:m}}function Cf(i){let t=g("section",{class:"bc-workspace bc-fit","aria-label":"Fit analysis"}),e=null,n=null,s="seated",r=!0,a=null,o=null,l=0,c=g("select",{class:"bc-select","aria-label":"Choose declared fit",onChange:()=>{let D=c.value;D&&i.navigate({view:"fit",name:D,pose:s})}}),h=g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:()=>{if(!a?.view)return;let D=n?.includes("+")?n.split("+")[0]:a.a.split(",")[0]?.trim()||n;D&&i.navigate({view:"3d",name:D})}},wt("cube",14),"Open in 3D"),d=g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:()=>i.openOnMac(f())},wt("mac",14),"Open on Mac"),u=g("div",{class:"bc-ws-header"},g("div",{class:"bc-ws-title-row"},g("h1",{class:"bc-ws-title"},"Fit"),g("div",{class:"bc-ws-actions"},c,h,d))),m=g("div",{class:"bc-ws-scroll bc-fit-body"});t.append(u,m);let p=null,x=null;function f(){return{view:"fit",name:n,pose:s,map:r}}async function _({force:D=!1}={}){if(!e||!n||!p)return;let E=++l;x?.classList.remove("hidden");try{let P=Li(e,f(),1e3,750),I=await i.assets.getUrl(P,{force:D,fallbackType:"image/png"});if(E!==l)return;p.src=I.url,p.classList.add("is-loaded"),x?.classList.add("hidden")}catch(P){if(E!==l)return;x?.classList.add("hidden"),i.toast(`Fit render failed: ${P?.message||P}`,"bad")}}function y(D){Et(c);let E=Array.isArray(D)?D:[];n&&!E.some(P=>P.id===n)&&c.appendChild(g("option",{value:n,selected:!0},n));for(let P of E){let I=P.state&&P.state!=="unmeasured"?` \xB7 ${P.state}`:"";c.appendChild(g("option",{value:P.id,selected:P.id===n},`${P.name||P.id}${I}`))}c.classList.toggle("hidden",c.options.length===0)}function w(D){if(Et(m),D.length>1){let H=g("div",{class:"bc-pill-strip"});for(let st of D){let q=v(st.state);H.appendChild(g("button",{class:`bc-pill-tab ${st.id===n?"is-active":""}`,type:"button",onClick:()=>i.navigate({view:"fit",name:st.id,pose:s})},g("span",{class:`bc-dot bc-dot--${q}`}),st.name||st.id))}m.appendChild(H)}let E=a;if(!E){m.appendChild(g("div",{class:"bc-empty-state"},wt("fit",28,"bc-empty-icon"),g("h2",null,"No fit selected"),g("p",null,D.length?"Choose a declared fit above to inspect clearances and travel.":"Declare a [[fit]] in bomcad.toml or choose a part with neighbouring solids."))),M();return}let P=g("div",{class:`bc-banner bc-banner--${E.tone}`},g("div",{class:"bc-banner-head"},g("span",{class:`bc-fit-badge bc-fit-badge--${E.state}`},E.label),g("strong",null,`${E.a} vs ${E.b}`)),E.summary?g("p",{class:"bc-banner-copy"},E.summary):null,E.reasons.length?g("ul",{class:"bc-reasons-list"},...E.reasons.map(H=>g("li",null,H))):null),I=E.travel&&E.travel.freeMm!==null?E.travel.meantMm!==null?`${Fn(E.travel.freeMm,1)} / ${Fn(E.travel.meantMm,1)}`:Fn(E.travel.freeMm,1):"\u2014",F=g("div",{class:"bc-kpi-grid"},C("Least Clearance",E.leastMm!==null?Fn(E.leastMm,3):"\u2014","Minimum surface gap"),C("Meant Range",E.meantText,"Target tolerance"),C("Interference",Xr(E.interferenceMm3),E.interferenceMm3>0?"Material overlap":"No overlap"),C("Pull Travel",I,E.travel?"Free along pull":"No pull direction"));p=g("img",{class:"bc-render-img",alt:`Fit clearance map for ${n}`}),x=g("div",{class:"bc-render-busy"},g("div",{class:"bc-spinner"}),g("span",null,"Rendering clearance map\u2026"));let L=g("div",{class:"bc-seg bc-seg--inline",role:"group","aria-label":"Fit pose"},g("button",{class:`bc-seg-btn ${s==="seated"?"is-active":""}`,type:"button","aria-pressed":String(s==="seated"),onClick:()=>{s!=="seated"&&(s="seated",w(D),_())}},"Seated"),g("button",{class:`bc-seg-btn ${s==="apart"?"is-active":""}`,type:"button","aria-pressed":String(s==="apart"),onClick:()=>{s!=="apart"&&(s="apart",w(D),_())}},"Apart")),V=g("button",{class:`bc-btn bc-btn--sm ${r?"is-active":""}`,type:"button","aria-pressed":String(r),onClick:()=>{r=!r,w(D),_()}},"Heatmap"),G=g("div",{class:"bc-card bc-render-card"},g("div",{class:"bc-card-toolbar"},g("span",{class:"bc-card-title"},"Clearance View"),g("div",{class:"bc-ws-actions"},L,V)),g("div",{class:"bc-render-stage"},p,x),g("div",{class:"bc-fit-legend"},A("#E5484D","Cuts"),A("#F5A524","Tight"),A("#30A46C","Fits"),A("#8DA4EF","Loose")));m.append(P,F,G),M()}function M(){let D=Array.isArray(o?.neighbours)?o.neighbours:[],E=Array.isArray(o?.side)?o.side[0]:null;!D.length||!E||m.appendChild(g("div",{class:"bc-card"},g("div",{class:"bc-card-toolbar"},g("span",{class:"bc-card-title"},`Nearby Solids (${D.length})`)),g("div",{class:"bc-neighbour-list"},...D.slice(0,12).map(P=>g("button",{class:"bc-neighbour-row",type:"button",onClick:()=>i.navigate({view:"fit",name:`${E}+${P.name}`,pose:s})},g("span",{class:"bc-mono"},P.name),g("span",{class:"bc-num bc-soft"},Fn(P.mm,2)))))))}function A(D,E){return g("span",{class:"bc-legend-item"},g("span",{class:"bc-legend-dot",style:{background:D}}),E)}function C(D,E,P=""){return g("div",{class:"bc-kpi"},g("div",{class:"bc-kpi-label"},D),g("div",{class:"bc-kpi-value bc-num"},E),P?g("div",{class:"bc-kpi-sub"},P):null)}function v(D){switch(String(D||"").toLowerCase()){case"pass":case"fits":return"good";case"tight":case"measuring":return"warn";case"fail":case"cuts":return"bad";case"loose":return"info";default:return"muted"}}async function b(D,E={},{checksData:P=null,partsData:I=null,force:F=!1}={}){e=D,s=E.pose==="apart"?"apart":"seated",r=E.map===void 0?!0:!!E.map,a=null,o=null;let L=(P?.checks||[]).filter(G=>G.kind==="fit"&&G.id.startsWith("fit:")).map(G=>({id:G.id.slice(4),name:G.title,state:G.state})),V=E.name||null;if(!V&&L.length>0&&(V=L[0].id),!V&&I?.all?.length){let G=I.all.find(H=>H.views.includes("fit"));G&&(V=G.name)}if(n=V,!D||!V){y(L),w(L);return}Et(m),m.appendChild(g("div",{class:"bc-loading-row"},g("div",{class:"bc-spinner"}),`Measuring fit ${V}\u2026`));try{let G=E.moving&&E.fixed?ce({project:D,model:V,a:E.moving,b:E.fixed}):V.includes("+")?(()=>{let[q,Q]=V.split("+");return ce({project:D,a:q,b:Q})})():ce({project:D,fit:V}),[H,st]=await Promise.all([i.tunnel.call("fit.choices",ce({project:D,name:V})).catch(()=>null),i.tunnel.call("fit.measure",G).catch(q=>({_error:q}))]);if(o=H,Array.isArray(H?.fits)&&H.fits.length)for(let q of H.fits)L.some(Q=>Q.id===q.id)||L.push(q);if(st?._error){if(H?.neighbours?.length){a=null,y(L),w(L);return}throw st._error}a=yf(st),y(L),w(L),_({force:F})}catch(G){y(L),Et(m),m.appendChild(g("div",{class:"bc-empty-state is-error"},wt("fit",28,"bc-empty-icon"),g("h2",null,"Could not measure fit"),g("p",null,String(G?.message||G)))),M()}}return{el:t,load:b}}function Rf(i){let t=g("section",{class:"bc-workspace bc-guides","aria-label":"Guides and Drawings"}),e=null,n={guides:[],shelves:[],total:0},s=g("span",{class:"bc-ws-count bc-num"}),r=g("div",{class:"bc-ws-header"},g("div",{class:"bc-ws-title-row"},g("h1",{class:"bc-ws-title"},"Guides"),s)),a=g("div",{class:"bc-ws-scroll bc-guides-body"}),o=g("div",{class:"bc-modal hidden",role:"dialog","aria-modal":"true","aria-label":"PDF viewer"});t.append(r,a,o);function l(){o.classList.add("hidden"),Et(o)}async function c(u){if(!e||!u?.name)return;Et(o);let m=g("div",{class:"bc-pdf-stage"},g("div",{class:"bc-loading-row"},g("div",{class:"bc-spinner"}),`Streaming ${u.title}\u2026`)),p=g("a",{class:"bc-btn bc-btn--sm hidden",target:"_blank",rel:"noopener noreferrer"},wt("external",14),"Open PDF"),x=g("a",{class:"bc-btn bc-btn--primary bc-btn--sm hidden",download:u.name.split("/").pop()||"guide.pdf"},wt("download",14),"Download"),f=g("div",{class:"bc-modal-sheet bc-pdf-modal"},g("header",{class:"bc-modal-head"},g("div",{class:"bc-modal-title-wrap"},g("h2",{class:"bc-modal-title"},u.title),g("span",{class:"bc-cell-sub bc-mono"},u.name,u.pages?` \xB7 ${u.pages} page${u.pages===1?"":"s"}`:"")),g("div",{class:"bc-ws-actions"},p,x,g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:()=>i.openOnMac({view:"guide",name:u.name})},wt("mac",14),"Mac"),g("button",{class:"bc-icon-btn",type:"button","aria-label":"Close PDF viewer",onClick:l},wt("close",18)))),m);o.appendChild(f),o.classList.remove("hidden");try{let _=mf(e,u.name),y=await i.assets.getUrl(_,{fallbackType:"application/pdf"});p.href=y.url,p.classList.remove("hidden"),x.href=y.url,x.classList.remove("hidden"),Et(m);let w=g("iframe",{class:"bc-pdf-frame",src:y.url,title:u.title}),M=i.session?.isIOS?g("div",{class:"bc-pdf-ios-bar"},g("span",null,`PDF ready (${dl(y.size)}). For multi-page pinch-zoom on iOS, tap Open PDF.`)):null;m.append(M,w)}catch(_){Et(m),m.appendChild(g("div",{class:"bc-empty-state is-error"},g("h2",null,"Could not load PDF"),g("p",null,String(_?.message||_))))}}function h(){if(Et(a),s.textContent=`${n.total} document${n.total===1?"":"s"}`,!n.shelves.length){a.appendChild(g("div",{class:"bc-empty-state"},wt("guide",28,"bc-empty-icon"),g("h2",null,"No guides or drawings"),g("p",null,"PDF datasheets, assembly guides, and technical drawings in this project folder appear here.")));return}for(let u of n.shelves){let m=g("div",{class:"bc-guides-grid"});for(let p of u.items){let x=g("article",{class:"bc-guide-card"},g("button",{class:"bc-guide-hit",type:"button",onClick:()=>c(p)},g("div",{class:"bc-guide-cover"},wt("guide",26),p.pages!==null?g("span",{class:"bc-guide-pages bc-num"},`${p.pages}p`):null),g("div",{class:"bc-guide-info"},g("h3",{class:"bc-guide-title"},p.title),p.summary?g("p",{class:"bc-guide-summary"},p.summary):null,g("div",{class:"bc-cell-sub bc-mono"},p.name))),p.parts.length?g("div",{class:"bc-guide-parts"},...p.parts.slice(0,4).map(f=>g("button",{class:"bc-chip-btn bc-mono",type:"button",onClick:()=>i.navigate({view:"3d",name:f})},f))):null);m.appendChild(x)}a.appendChild(g("section",{class:"bc-section-block"},g("header",{class:"bc-section-head"},g("h2",null,u.title),g("span",{class:"bc-section-count bc-num"},String(u.items.length))),m))}}async function d(u,m={}){if(e=u,l(),!u){n={guides:[],shelves:[],total:0},h();return}Et(a),a.appendChild(g("div",{class:"bc-loading-row"},g("div",{class:"bc-spinner"}),"Loading guides\u2026"));try{let p=await i.tunnel.call("guides.list",ce({project:u}));if(n=bf(p),h(),m.name){let x=n.guides.find(f=>f.name===m.name);x&&c(x)}}catch(p){Et(a),a.appendChild(g("div",{class:"bc-empty-state is-error"},g("h2",null,"Could not load guides"),g("p",null,String(p?.message||p))))}}return{el:t,load:d,closeModal:l}}function Pf(i){let t="details",e=null,n=null,s=null,r=null,a=[],o=0,l=g("div",{class:"bc-insp-title"},"Details"),c=g("div",{class:"bc-insp-sub bc-mono"}),h=g("div",{class:"bc-seg bc-insp-tabs",role:"tablist"}),d=g("div",{class:"bc-insp-body"}),u=g("div",{class:"bc-sheet-handle",title:"Drag or tap to resize"},g("span",{class:"bc-sheet-pill"})),m=g("button",{class:"bc-icon-btn bc-icon-btn--sm",type:"button","aria-label":"Close Inspector",onClick:()=>i.onClose?.()},wt("close",15)),p=g("aside",{class:"bc-inspector","aria-label":"Inspector"},u,g("header",{class:"bc-insp-head"},g("div",{class:"bc-insp-head-text"},l,c),m),h,d),x=null;u.addEventListener("pointerdown",b=>{x=b.clientY}),u.addEventListener("pointerup",b=>{if(x===null)return;let D=b.clientY-x;x=null,D>45?i.onClose?.():D<-30?p.classList.toggle("is-expanded",!0):p.classList.toggle("is-expanded")});function f(){Et(h);let b=n?.view==="3d",D=[{id:"details",label:"Details"}];b&&n?.name&&(D.push({id:"solids",label:`Solids (${a.length})`}),D.push({id:"versions",label:"Versions"})),D.some(E=>E.id===t)||(t="details"),h.classList.toggle("hidden",D.length<2);for(let E of D)h.appendChild(g("button",{class:`bc-seg-btn ${t===E.id?"is-active":""}`,type:"button",role:"tab","aria-selected":String(t===E.id),onClick:()=>{t=E.id,f(),_()}},E.label))}function _(){if(Et(d),t==="solids"){M();return}if(t==="versions"){A();return}y()}function y(){if(!s){d.appendChild(g("div",{class:"bc-muted-empty bc-pad"},"Select a part, model, fit, or check to inspect its details."));return}let b=Array.isArray(s.sections)?s.sections:[];if(!b.length){d.appendChild(g("div",{class:"bc-muted-empty bc-pad"},"No additional details."));return}for(let D of b){let E=g("div",{class:"bc-kv-list"});for(let P of D.rows||[])E.appendChild(w(P));d.appendChild(g("section",{class:"bc-insp-section"},g("h3",{class:"bc-insp-sec-title"},D.title),E))}}function w(b){let D=g("dt",{class:"bc-kv-label"},b.label||""),E=g("dd",{class:`bc-kv-val ${b.stale?"is-stale":""}`});if(Array.isArray(b.links)&&b.links.length){let P=g("div",{class:"bc-link-chips"});for(let I of b.links)P.appendChild(g("button",{class:"bc-link-chip",type:"button",onClick:()=>{I.view&&i.navigate(I.view)}},I.title||"Open"));E.appendChild(P),b.value&&E.appendChild(g("span",{class:"bc-soft"},` ${b.value}`))}else if(b.copy)E.append(g("pre",{class:"bc-kv-code-block"},b.copy),g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:async()=>{let P=await ml(b.copy);i.toast(P?"Copied":"Could not copy",P?"good":"warn")}},wt("copy",13),"Copy"));else if(b.time){let P=b.lead?`${b.lead} `:"";E.classList.add("bc-num"),E.textContent=`${P}${Qi(b.time)}`}else b.code&&E.classList.add("bc-mono"),E.textContent=b.value||"";return g("dl",{class:"bc-kv-row"},D,E)}function M(){if(!a.length){d.appendChild(g("div",{class:"bc-muted-empty bc-pad"},"No solids loaded in 3D view."));return}let b=g("div",{class:"bc-insp-toolbar"},g("span",{class:"bc-soft bc-num"},`${a.length} solid${a.length===1?"":"s"}`),g("button",{class:"bc-link-btn",type:"button",onClick:()=>i.stage3d?.resetSolids()},"Show all")),D=g("div",{class:"bc-solids-list bc-solids-list--tall"});for(let E of a)D.appendChild(g("div",{class:`bc-solid-row ${E.hidden?"is-hidden":""} ${E.lit?"is-lit":""}`},g("button",{class:"bc-icon-btn bc-icon-btn--xs",type:"button",title:E.hidden?"Show":"Hide",onClick:()=>i.stage3d?.toggleSolidHidden(E.index)},wt(E.hidden?"eyeOff":"eye",14)),g("button",{class:"bc-solid-name",type:"button",onClick:()=>i.stage3d?.highlightSolid(E.index)},E.name),g("button",{class:"bc-chip-btn",type:"button",onClick:()=>i.stage3d?.soloSolid(E.index)},"Solo")));d.append(b,D)}function A(){let b=Array.isArray(r?.versions)?r.versions:[];if(!b.length){d.appendChild(g("div",{class:"bc-muted-empty bc-pad"},"Earlier snapshots of this model appear here automatically once the file changes on disk."));return}let D=g("div",{class:"bc-versions-list"});for(let E of b){let P=String(E.digest||"").slice(0,12);D.appendChild(g("div",{class:`bc-version-row ${E.current?"is-current":""}`},g("div",{class:"bc-version-meta"},g("div",{class:"bc-version-line"},g("span",{class:"bc-mono"},P),E.current?g("span",{class:"bc-status-badge bc-status-badge--good"},"Current"):null),g("div",{class:"bc-cell-sub bc-num"},`${Qi(E.seen)} \xB7 ${dl(E.size)}`)),!E.current&&n?.name?g("div",{class:"bc-version-btns"},g("button",{class:"bc-chip-btn",type:"button",onClick:()=>i.navigate({view:"3d",name:n.name,was:P})},"View"),g("button",{class:"bc-chip-btn is-accent",type:"button",onClick:()=>i.navigate({view:"3d",name:n.name,compare:"difference",was:P})},"Diff")):null))}d.appendChild(D)}async function C(b,D){if(e=b,n=D,f(),!b||!D){s=null,r=null,l.textContent="Details",c.textContent="",_();return}let E=++o;try{let P=i.tunnel.call("view.details",{project:b,view:D}),I=D.view==="3d"&&D.name?i.tunnel.call("versions.list",ce({project:b,name:D.name})).catch(()=>null):Promise.resolve(null),[F,L]=await Promise.all([P,I]);if(E!==o)return;s=F,r=L,l.textContent=F?.title||"Details",c.textContent=F?.subtitle||"",f(),_()}catch{if(E!==o)return;if(D.name)try{let P=await i.tunnel.call("part.details",ce({project:b,name:D.name}));if(E!==o)return;s=P,l.textContent=P?.item?.title||D.name,c.textContent=P?.item?.subtitle||"",f(),_();return}catch{}s=null,_()}}function v(b){a=Array.isArray(b)?b:[],f(),t==="solids"&&_()}return{el:p,load:C,setSolids:v}}var Hv={assembly:"Assembly",made:"Made",bought:"Bought",tool:"Tool",other:"Other",file:"File"};function If(i){let t=g("section",{class:"bc-workspace bc-parts","aria-label":"Parts catalog"}),e="",n="all",s={sections:[],all:[],total:0},r=null,a=new Map,o=g("input",{class:"bc-search-input",type:"search",placeholder:"Search parts, IDs, or filenames\u2026","aria-label":"Search parts",onInput:()=>{e=o.value.trim().toLowerCase(),f()}}),l=g("div",{class:"bc-pill-strip",role:"tablist","aria-label":"Filter sections"}),c=g("span",{class:"bc-ws-count bc-num"}),h=g("div",{class:"bc-ws-header"},g("div",{class:"bc-ws-title-row"},g("h1",{class:"bc-ws-title"},"Parts"),c),g("div",{class:"bc-search-wrap"},wt("search",15,"bc-search-icon"),o),l),d=g("div",{class:"bc-ws-scroll bc-parts-body"});t.append(h,d);let u=typeof IntersectionObserver<"u"?new IntersectionObserver(M=>{for(let A of M){if(!A.isIntersecting)continue;let C=A.target.dataset.thumbPart;C&&(u.unobserve(A.target),m(C))}},{root:d,rootMargin:"160px 0px"}):null;async function m(M,{force:A=!1}={}){if(!r)return;let C=a.get(M);if(!(!C||C.loaded&&!A))try{let v=pf(r,M,320),b=await i.assets.getUrl(v,{force:A,fallbackType:"image/png"});C.img.isConnected&&(C.img.src=b.url,C.img.classList.add("is-loaded"),C.placeholder.classList.add("hidden"),C.loaded=!0)}catch{}}function p(){Et(l);let M=[{id:"all",label:`All (${s.total})`}];for(let A of s.sections)M.push({id:A.title,label:`${A.title} (${A.items.length})`});M.some(A=>A.id===n)||(n="all");for(let A of M)l.appendChild(g("button",{class:`bc-pill-tab ${n===A.id?"is-active":""}`,type:"button",role:"tab","aria-selected":String(n===A.id),onClick:()=>{n=A.id,p(),f()}},A.label))}function x(M){return e?M.title.toLowerCase().includes(e)||M.name.toLowerCase().includes(e)||M.subtitle.toLowerCase().includes(e)||M.kind.toLowerCase().includes(e):!0}function f(){Et(d),a.clear();let M=s.sections.filter(C=>n==="all"||C.title===n).map(C=>({title:C.title,items:C.items.filter(x)})).filter(C=>C.items.length>0),A=M.reduce((C,v)=>C+v.items.length,0);if(c.textContent=e||n!=="all"?`${A} of ${s.total}`:`${s.total} part${s.total===1?"":"s"}`,!M.length){d.appendChild(g("div",{class:"bc-empty-state"},wt("grid",28,"bc-empty-icon"),g("h2",null,e?"No matching parts":"No parts in this project"),g("p",null,e?`Nothing matched "${e}". Try another name or ID.`:"Add a 3D model or catalog file to this folder on your Mac to see it here."),e?g("button",{class:"bc-btn",type:"button",onClick:()=>{o.value="",e="",f()}},"Clear search"):null));return}for(let C of M){let v=g("div",{class:"bc-parts-grid"});for(let b of C.items){let D=g("img",{class:"bc-part-thumb-img",alt:b.title,loading:"lazy",decoding:"async"}),E=g("div",{class:"bc-part-thumb-ph"},wt(b.views.includes("3d")?"cube":b.marks.print?"layers":"grid",26)),P=g("div",{class:"bc-part-thumb",dataset:b.hasThumb?{thumbPart:b.name}:{}},E,D,g("div",{class:"bc-part-marks"},b.marks.failing?g("span",{class:"bc-dot-fail",title:"Has failing check","aria-label":"Failing check"}):null,b.marks.print?g("span",{class:"bc-mark-chip",title:"Has sliced print preview"},wt("layers",12)):null)),I=Hv[b.kind]||b.kind,F=g("button",{class:"bc-part-card",type:"button",onClick:()=>{let L=pl(b);i.navigate(L,{part:b})}},P,g("div",{class:"bc-part-meta"},g("div",{class:"bc-part-title"},b.title),g("div",{class:"bc-part-subrow"},b.subtitle?g("span",{class:"bc-part-id bc-mono"},b.subtitle):g("span",{class:"bc-part-id bc-mono"},b.name),g("span",{class:`bc-kind-pill bc-kind--${b.kind}`},I))));v.appendChild(F),b.hasThumb&&(a.set(b.name,{img:D,placeholder:E,loaded:!1}),u?u.observe(P):m(b.name))}d.appendChild(g("section",{class:"bc-parts-section"},g("header",{class:"bc-section-head"},g("h2",null,C.title),g("span",{class:"bc-section-count bc-num"},String(C.items.length))),v))}}async function _(M,{partsData:A=null}={}){if(r=M,!M){s={sections:[],all:[],total:0},p(),f();return}if(A){s=A,p(),f();return}Et(d),d.appendChild(g("div",{class:"bc-loading-row"},g("div",{class:"bc-spinner"}),"Loading catalog\u2026"));try{let C=await i.tunnel.call("parts.list",ce({project:M}));s=fl(C),p(),f()}catch(C){Et(d),d.appendChild(g("div",{class:"bc-empty-state is-error"},g("h2",null,"Could not load parts"),g("p",null,String(C?.message||C))))}}function y(M,A){M!==r||!A||a.has(A)&&m(A,{force:!0})}function w(){u?.disconnect()}return{el:t,load:_,onThumbReady:y,destroy:w}}var Gv=[{id:"type",label:"Feature"},{id:"height",label:"Layer"},{id:"speed",label:"Speed"},{id:"filament",label:"Filament"}];function Lf(i){let t=g("section",{class:"bc-workspace bc-print","aria-label":"Print preview"}),e=null,n=null,s=null,r=null,a=1,o="type",l=[],c=0,h=null,d=g("select",{class:"bc-select","aria-label":"Choose printable part",onChange:()=>{let I=d.value;I&&(I.startsWith("comp:")?(s=I.slice(5),i.navigate({view:"print",name:n,component:s})):(s=null,i.navigate({view:"print",name:I})))}}),u=g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:()=>{n&&i.navigate({view:"3d",name:s||n})}},wt("cube",14),"3D Model"),m=g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:()=>i.openOnMac(M())},wt("mac",14),"Open on Mac"),p=g("div",{class:"bc-ws-header"},g("div",{class:"bc-ws-title-row"},g("h1",{class:"bc-ws-title"},"Print"),g("div",{class:"bc-ws-actions"},d,u,m))),x=g("div",{class:"bc-ws-scroll bc-print-body"});t.append(p,x);let f=null,_=null,y=null,w=null;function M(){let I={view:"print",name:n};return s&&(I.component=s),r&&r.layers>0&&(I.layer=Math.max(1,Math.min(r.layers,a))),o&&o!=="type"&&(I.color=lh(o)),I}async function A({force:I=!1}={}){if(!e||!n||!f)return;let F=++c;_?.classList.remove("hidden");try{let L=M(),V=Li(e,L,1e3,750),G=await i.assets.getUrl(V,{force:I,fallbackType:"image/png"});if(F!==c)return;f.src=G.url,f.classList.add("is-loaded"),_?.classList.add("hidden")}catch(L){if(F!==c)return;_?.classList.add("hidden"),i.toast(`Print preview failed: ${L?.message||L}`,"bad")}}function C(I=!1){if(h&&(clearTimeout(h),h=null),y&&r&&(y.textContent=`Layer ${a} / ${r.layers}`),I){A();return}h=setTimeout(()=>{h=null,A()},140)}function v(I){if(Et(d),l.length>1){for(let F of l){let L=`comp:${F.id}`;d.appendChild(g("option",{value:L,selected:(s||n)===F.id},F.name||F.id))}d.classList.remove("hidden");return}if(I.length>0){for(let F of I)d.appendChild(g("option",{value:F.name,selected:F.name===n},F.title));d.classList.remove("hidden")}else d.classList.add("hidden")}function b(){Et(x);let I=r;if(!I){x.appendChild(g("div",{class:"bc-empty-state"},wt("layers",28,"bc-empty-icon"),g("h2",null,"No sliced print available"),g("p",null,"Slice a part in your slicer and save the .gcode.3mf or .gcode in your project folder to inspect toolpaths and layer previews here.")));return}let F=I.freshness==="current"?"good":I.freshness==="stale"?"warn":"muted",L=g("div",{class:`bc-banner bc-banner--${F}`},g("div",{class:"bc-banner-head"},g("span",{class:`bc-status-badge bc-status-badge--${F}`},I.freshness==="current"?"Current":I.freshness==="stale"?"Out of date":"Unverified"),g("strong",null,I.verdict)),I.why||I.said?g("p",{class:"bc-banner-copy"},I.why||I.said):null,I.next?g("p",{class:"bc-banner-hint"},I.next):null),V=[I.printer,I.nozzle?`${I.nozzle} mm nozzle`:null,I.slicer].filter(Boolean).join(" \xB7 "),G=g("div",{class:"bc-kpi-grid"},D("Layers",I.layers?I.layers.toLocaleString("en-US"):"\u2014",I.plates>1?`Plate ${I.plate} of ${I.plates}`:`Plate ${I.plate}`),D("Print Time",I.seconds!==null?sh(I.seconds):"Recorded",I.isRecording?"Layer recording":"Estimated total"),D("Filament",I.grams!==null?ah(I.grams):"\u2014",I.materials.length?I.materials.join(", "):"Material"),D("Printer",I.printer||I.slicer||"\u2014",V||"Slicer profile"));f=g("img",{class:"bc-render-img",alt:`Print toolpath preview for ${n}`}),_=g("div",{class:"bc-render-busy"},g("div",{class:"bc-spinner"}),g("span",null,"Rendering plate\u2026"));let H=g("div",{class:"bc-seg bc-seg--inline",role:"radiogroup","aria-label":"Toolpath color mode"});for(let it of Gv){let St=I.isRecording&&(it.id==="speed"||it.id==="filament");H.appendChild(g("button",{class:`bc-seg-btn ${o===it.id?"is-active":""}`,type:"button",disabled:St,"aria-pressed":String(o===it.id),onClick:()=>{St||o===it.id||(o=it.id,b(),A())}},it.label))}y=g("span",{class:"bc-num bc-layer-readout"},I.layers>0?`Layer ${a} / ${I.layers}`:"All layers"),w=g("input",{class:"bc-range",type:"range",min:"1",max:String(Math.max(1,I.layers||1)),value:String(Math.max(1,Math.min(I.layers||1,a))),"aria-label":"Print layer",onInput:()=>{a=Number(w.value)||1,C(!1)},onChange:()=>{a=Number(w.value)||1,C(!0)}});let st=I.layers>1?g("div",{class:"bc-scrubber-bar"},g("div",{class:"bc-scrubber-head"},g("span",{class:"bc-scrubber-label"},"Layer Scrubber"),y),g("div",{class:"bc-scrubber-row"},g("button",{class:"bc-btn bc-btn--sm",type:"button",title:"Previous layer",onClick:()=>{a=Math.max(1,a-1),w.value=String(a),C(!0)}},"\u2212"),w,g("button",{class:"bc-btn bc-btn--sm",type:"button",title:"Next layer",onClick:()=>{a=Math.min(I.layers,a+1),w.value=String(a),C(!0)}},"+"))):null,q=g("div",{class:"bc-card bc-render-card"},g("div",{class:"bc-card-toolbar"},g("span",{class:"bc-card-title"},"Toolpath Preview"),H),g("div",{class:"bc-render-stage"},f,_),st),Q=I.features.length>0?g("div",{class:"bc-card"},g("div",{class:"bc-card-toolbar"},g("span",{class:"bc-card-title"},"Feature Breakdown")),g("div",{class:"bc-table-wrap"},g("table",{class:"bc-table"},g("thead",null,g("tr",null,g("th",null,"Feature"),g("th",{class:"is-num"},"Time"),g("th",{class:"is-num"},"Filament"))),g("tbody",null,...I.features.map(it=>g("tr",null,g("td",null,String(it.type||"\u2014").replace(/_/g," ")),g("td",{class:"is-num bc-num"},sh(it.seconds)),g("td",{class:"is-num bc-num"},ah(it.grams)))))))):null;x.append(L,G,q,Q)}function D(I,F,L=""){return g("div",{class:"bc-kpi"},g("div",{class:"bc-kpi-label"},I),g("div",{class:"bc-kpi-value bc-num"},F),L?g("div",{class:"bc-kpi-sub"},L):null)}async function E(I,F={},{printableParts:L=[],force:V=!1}={}){e=I,l=[],s=F.component||null,o=lh(F.color||"type");let G=F.name||null;if(!G&&L.length>0&&(G=L[0].name),n=G,!I||!G){r=null,v(L),b();return}Et(x),x.appendChild(g("div",{class:"bc-loading-row"},g("div",{class:"bc-spinner"}),`Reading print summary for ${G}\u2026`));try{let[H,st]=await Promise.all([i.tunnel.call("view.resolve",{project:I,view:ce({view:"print",name:G,component:s})}).catch(()=>null),i.tunnel.call("print.summary",ce({project:I,name:G,component:s,plate:F.plate}))]);Array.isArray(H?.prints)&&(l=H.prints),!s&&H?.printPart&&H.printPart!==G&&(s=H.printPart),r=vf(st),a=F.layer?Math.max(1,Math.min(r?.layers||1,Number(F.layer))):r?.layers||1,v(L),b(),A({force:V})}catch(H){r=null,v(L),Et(x),x.appendChild(g("div",{class:"bc-empty-state is-error"},wt("layers",28,"bc-empty-icon"),g("h2",null,"Could not load print"),g("p",null,String(H?.message||H))))}}function P(){h&&clearTimeout(h)}return{el:t,load:E,destroy:P}}var Df=[{id:"iso",label:"Iso",angles:"-45,35.264"},{id:"top",label:"Top",angles:"-90,89.9"},{id:"front",label:"Front",angles:"-90,0"},{id:"right",label:"Right",angles:"0,0"},{id:"back",label:"Back",angles:"90,0"},{id:"left",label:"Left",angles:"180,0"}];function Nf(i){let t=g("section",{class:"bc-stage3d","aria-label":"3D Stage"}),e=document.createElement("bomcad-viewer");e.setAttribute("no-worker",""),e.setAttribute("transparent",""),e.setAttribute("theme",i.getEffectiveTheme()),e.className="bc-viewer-el";let n=g("div",{class:"bc-stage-hud-left"}),s=g("div",{class:"bc-glass bc-stage-title-pill"}),r=g("div",{class:"bc-glass bc-seg bc-mode-switcher hidden",role:"tablist","aria-label":"Part view mode"}),a=g("div",{class:"bc-glass bc-version-pill hidden"});n.append(s,r,a);let o=g("div",{class:"bc-stage-hud-right"}),l=g("button",{class:"bc-seg-btn is-active",type:"button",title:"Select / Orbit mode","aria-pressed":"true",onClick:()=>Bt("select")},wt("orbit",15),g("span",null,"Orbit")),c=g("button",{class:"bc-seg-btn",type:"button",title:"Pick a face or edge (P)","aria-pressed":"false",onClick:()=>Bt("pick")},wt("pick",15),g("span",null,"Pick")),h=g("div",{class:"bc-glass bc-seg",role:"group","aria-label":"Pointer mode"},l,c),d=g("button",{class:"bc-glass bc-tool-btn",type:"button",title:"Frame model (F)",onClick:()=>e.frame()},wt("frame",15),g("span",{class:"bc-tool-label"},"Fit")),u=!1,m=g("button",{class:"bc-glass bc-tool-btn",type:"button",title:"Toggle X-Ray","aria-pressed":"false",onClick:()=>jt()},wt("xray",15),g("span",{class:"bc-tool-label"},"X-Ray")),p=!1,x=g("div",{class:"bc-glass bc-popover bc-cam-menu hidden",role:"menu"});for(let $ of Df.slice(0,4))x.appendChild(g("button",{class:"bc-menu-item",type:"button",onClick:()=>{oe($.angles),gt()}},$.label));let f=g("button",{class:"bc-glass bc-tool-btn",type:"button",title:"Camera presets","aria-expanded":"false",onClick:$=>{$.stopPropagation();let rt=!p;gt(),p=rt,x.classList.toggle("hidden",!p),f.setAttribute("aria-expanded",String(p))}},wt("cube",15),g("span",{class:"bc-tool-label"},"View"),wt("chevronDown",13)),_=g("div",{class:"bc-popover-anchor"},f,x),y=!1,w=g("div",{class:"bc-solids-list"}),M=g("input",{class:"bc-input bc-input--sm",type:"search",placeholder:"Filter solids\u2026","aria-label":"Filter solids",onInput:()=>Re()}),A=g("div",{class:"bc-glass bc-popover bc-solids-popover hidden",onClick:$=>$.stopPropagation()},g("div",{class:"bc-popover-head"},g("strong",null,"Solids"),g("button",{class:"bc-link-btn",type:"button",onClick:()=>Kt()},"Show all")),M,w),C=g("span",{class:"bc-badge-num"},"0"),v=g("button",{class:"bc-glass bc-tool-btn",type:"button",title:"Solids visibility","aria-expanded":"false",onClick:$=>{$.stopPropagation();let rt=!y;gt(),y=rt,A.classList.toggle("hidden",!y),v.setAttribute("aria-expanded",String(y)),y&&Re()}},wt("layers",15),g("span",{class:"bc-tool-label"},"Solids"),C),b=g("div",{class:"bc-popover-anchor"},v,A);o.append(h,d,m,_,b);let D=g("div",{class:"bc-stage-hud-top"},n,o),E=g("div",{class:"bc-compare-render hidden"}),P=g("div",{class:"bc-stage-overlay hidden"}),I=g("div",{class:"bc-glass bc-stage-stats hidden"}),F=g("span",{class:"bc-pick-summary-text"}),L=g("pre",{class:"bc-pick-code hidden"}),V=!1,G=g("button",{class:"bc-icon-btn bc-icon-btn--sm",type:"button",title:"Show full pick text",onClick:()=>{V=!V,L.classList.toggle("hidden",!V)}},wt("chevronDown",14)),H=g("button",{class:"bc-btn bc-btn--primary bc-btn--sm",type:"button",onClick:async()=>{if(!dt?.text)return;let $=await ml(dt.text);i.toast($?"Copied pick to clipboard":"Could not copy pick",$?"good":"warn")}},wt("copy",14),"Copy Pick"),st=g("button",{class:"bc-btn bc-btn--sm",type:"button",title:"Open this view on your Mac",onClick:()=>{let $=Ot?{...Ot}:null;$&&dt?.text&&($.pick=dt.text.split(`
`).filter(rt=>!rt.startsWith("file:"))),i.openOnMac($)}},wt("mac",14),"Open on Mac"),q=g("button",{class:"bc-icon-btn bc-icon-btn--sm",type:"button",title:"Clear selection (Esc)",onClick:()=>{e.clear(),Me()}},wt("close",14)),Q=g("div",{class:"bc-glass bc-pickbar hidden",role:"region","aria-label":"Selected geometry"},g("div",{class:"bc-pickbar-row"},g("div",{class:"bc-pickbar-label"},g("span",{class:"bc-pick-dot","aria-hidden":"true"}),F,G),g("div",{class:"bc-pickbar-actions"},H,st,q)),L);t.append(e,E,P,D,I,Q);let it=()=>gt();document.addEventListener("click",it);let St=null,Ot=null,tt=null,dt=null,Mt=null,Pt=0;function gt(){p&&(p=!1,x.classList.add("hidden"),f.setAttribute("aria-expanded","false")),y&&(y=!1,A.classList.add("hidden"),v.setAttribute("aria-expanded","false"))}function Bt($){let rt=$==="pick"?"pick":"select";e.setAttribute("mode",rt),l.classList.toggle("is-active",rt==="select"),l.setAttribute("aria-pressed",String(rt==="select")),c.classList.toggle("is-active",rt==="pick"),c.setAttribute("aria-pressed",String(rt==="pick"))}function oe($){e.removeAttribute("view"),e.setAttribute("view",$)}function It(){typeof e.highlight=="function"&&e.highlight([]),de()}function jt(){if(e.solids?.length){if(u=!u,u)for(let $ of e.solids)e.state.xray.add($.index);else e.state.xray.clear();m.classList.toggle("is-active",u),m.setAttribute("aria-pressed",String(u)),It()}}function Kt(){e.solids?.length&&(u=!1,m.classList.remove("is-active"),m.setAttribute("aria-pressed","false"),e.state.hidden.clear(),e.state.xray.clear(),e.state.lit.clear(),e.selected=-1,It(),Re())}function Dt(){if(!e.solids?.length)return[];let{hidden:$,xray:rt,lit:R}=e.state||{hidden:new Set,xray:new Set,lit:new Set};return e.solids.map(S=>({index:S.index,name:S.name,hidden:$.has(S.index),xray:rt.has(S.index),lit:R.has(S.index)||e.selected===S.index,triangles:S.data?.indices?Math.round(S.data.indices.length/3):0}))}function de(){let $=Dt();C.textContent=String($.length),i.onSolidsChanged?.($)}function ne($){e.state&&(e.state.hidden.has($)?e.state.hidden.delete($):e.state.hidden.add($),It(),Re())}function Se($){if(!e.solids?.length)return;let rt=e.solids[$];if(!rt)return;!e.state.hidden.has($)&&!e.state.xray.has($)&&e.solids.every(S=>S.index===$||e.state.xray.has(S.index))?(e.state.xray.clear(),e.state.lit.clear(),e.frame()):(e.state.hidden.delete($),e.only([rt.name]),e.frame([rt.name])),It(),Re()}function le($){if(!e.solids?.length)return;let rt=e.solids[$];rt&&(e.state.lit.has($)?e.state.lit.delete($):(e.state.lit.add($),e.frame([rt.name])),It(),Re())}function Re(){Et(w);let $=M.value.trim().toLowerCase(),rt=Dt().filter(R=>!$||R.name.toLowerCase().includes($));if(!rt.length){w.appendChild(g("div",{class:"bc-muted-empty"},"No matching solids."));return}for(let R of rt){let S=g("div",{class:`bc-solid-row ${R.hidden?"is-hidden":""} ${R.lit?"is-lit":""}`},g("button",{class:"bc-icon-btn bc-icon-btn--xs",type:"button",title:R.hidden?"Show solid":"Hide solid",onClick:()=>ne(R.index)},wt(R.hidden?"eyeOff":"eye",14)),g("button",{class:"bc-solid-name",type:"button",title:`Focus ${R.name}`,onClick:()=>le(R.index)},R.name),g("button",{class:"bc-chip-btn",type:"button",title:"Isolate solid",onClick:()=>Se(R.index)},"Solo"));w.appendChild(S)}}function ve($,rt){dt={text:$,summary:rt},F.textContent=rt,L.textContent=$,Q.classList.remove("hidden")}function Me(){dt=null,V=!1,L.classList.add("hidden"),Q.classList.add("hidden")}function we($,rt,{error:R=!1,action:S=null,loading:z=!1}={}){Et(P);let ot=g("div",{class:`bc-glass bc-overlay-card ${R?"is-error":""}`},z?g("div",{class:"bc-spinner","aria-hidden":"true"}):null,g("div",{class:"bc-overlay-title"},$),rt?g("p",{class:"bc-overlay-body"},rt):null,S?g("button",{class:"bc-btn bc-btn--primary",type:"button",onClick:S.onClick},S.label):null);P.appendChild(ot),P.classList.remove("hidden")}function Ee(){P.classList.add("hidden")}function k($){if(Et(r),!$){r.classList.add("hidden");return}let rt=Array.isArray($.views)?$.views:[],R=["3d","print","fit"].filter(z=>rt.includes(z));if(R.length<2){r.classList.add("hidden");return}let S={"3d":"3D",print:"Print",fit:"Fit"};for(let z of R)r.appendChild(g("button",{class:`bc-seg-btn ${z==="3d"?"is-active":""}`,type:"button",role:"tab","aria-selected":String(z==="3d"),onClick:()=>{z!=="3d"&&i.navigate({view:z,name:$.name})}},S[z]));r.classList.remove("hidden")}function pe($){if(Et(a),!$?.was&&!$?.compare){a.classList.add("hidden"),E.classList.add("hidden");return}let rt=$.compare?`Comparing (${$.compare})`:`Earlier version ${String($.was).slice(0,8)}`;a.append(g("span",{class:"bc-version-dot"}),g("span",null,rt),g("button",{class:"bc-link-btn",type:"button",onClick:()=>i.navigate({view:"3d",name:$.name})},"Current")),a.classList.remove("hidden")}function Xt($){if($){if(e.clear(),Array.isArray($.only)&&$.only.length&&e.only($.only),Array.isArray($.xray)&&$.xray.length&&e.xray($.xray),Array.isArray($.highlight)&&$.highlight.length&&e.highlight($.highlight),Array.isArray($.select)&&$.select.length&&e.select($.select[0]),Array.isArray($.hide)&&$.hide.length&&e.solids?.length){for(let rt of e.solids)$.hide.includes(rt.name)&&e.state.hidden.add(rt.index);It()}if($.camera){let rt=Df.find(R=>R.id===$.camera);rt&&oe(rt.angles)}Array.isArray($.pick)&&$.pick.length&&e.find($.pick.join(`
`))}}e.addEventListener("load",({detail:$})=>{let rt=$.solids?.length??0,R=Number($.triangles||0).toLocaleString("en-US");I.textContent=`${rt} solid${rt===1?"":"s"} \xB7 ${R} tris`,I.classList.remove("hidden"),de()}),e.addEventListener("pick",({detail:$})=>{$?.text&&ve($.text,xf($))}),e.addEventListener("select",({detail:$})=>{if(!$?.solid){e.pick||Me(),de();return}let rt=e.getAttribute("file")||Ot?.name||"",R=[];rt&&R.push(`file: ${rt}`),R.push(`solid: ${$.solid}`),ve(R.join(`
`),`solid \xB7 ${$.solid}`),de()});async function ie($,rt,R=null,{force:S=!1}={}){if(St=$,Ot=rt,tt=R,Me(),gt(),k(R),pe(rt),!$||!rt?.name){Et(s),s.append(g("span",{class:"bc-stage-title-main"},"3D Stage")),I.classList.add("hidden"),we("No model selected","Choose a part with a 3D model from the Parts catalog.",{action:{label:"Browse Parts",onClick:()=>i.navigate({view:"parts"})}});return}if(Et(s),s.append(g("span",{class:"bc-stage-title-main"},R?.title||rt.name),R?.subtitle?g("span",{class:"bc-stage-title-sub bc-mono"},R.subtitle):null),rt.compare){let ct=++Pt;we("Rendering comparison\u2026",`${rt.name} (${rt.compare})`,{loading:!0});try{let ht=Math.min(1600,Math.max(800,Math.round((t.clientWidth||960)*1.5))),J=Math.min(1200,Math.max(600,Math.round((t.clientHeight||720)*1.5))),j=Li($,rt,ht,J),ut=await i.assets.getUrl(j,{force:S,fallbackType:"image/png"});if(ct!==Pt)return;Et(E),E.append(g("img",{src:ut.url,alt:`Comparison of ${rt.name}`,class:"bc-compare-img"})),E.classList.remove("hidden"),Ee()}catch(ht){if(ct!==Pt)return;we("Could not render comparison",String(ht?.message||ht),{error:!0})}return}E.classList.add("hidden");let z={view:"3d",name:rt.name};rt.was&&(z.was=rt.was);let ot=`${$}::${JSON.stringify(z)}`;if(!S&&Mt===ot&&e.solids?.length){Ee(),Xt(rt),de();return}let et=++Pt;u=!1,m.classList.remove("is-active"),m.setAttribute("aria-pressed","false"),we("Loading 3D model\u2026",R?.title||rt.name,{loading:!0});try{let ct=ff($,z),ht=await i.tunnel.getAsset(ct);if(et!==Pt)return;let J=ht.bytes instanceof Uint8Array?ht.bytes:new Uint8Array(ht.bytes||[]);if(!J.length)throw new Error("Empty 3D model response from laptop.");let j=_f(J,rt.name);if(await e.loadBytes(J,{name:j}),et!==Pt)return;e.setAttribute("file",rt.name),Mt=ot,Ee(),Xt(rt),de()}catch(ct){if(et!==Pt)return;Mt=null,we("Could not load 3D model",String(ct?.message||ct),{error:!0,action:{label:"Retry",onClick:()=>ie($,rt,R,{force:!0})}})}}function pt($){e.setAttribute("theme",$==="dark"?"dark":"light")}function me(){document.removeEventListener("click",it)}return{el:t,load:ie,setTheme:pt,getSolids:Dt,toggleSolidHidden:ne,soloSolid:Se,highlightSolid:le,resetSolids:Kt,invalidateCache:()=>{Mt=null},destroy:me}}var Uf="bomcad.remote.theme",Ff="bomcad.remote.pwaDismissed",Wv=[{id:"parts",label:"Parts",icon:"grid"},{id:"3d",label:"3D Stage",icon:"cube"},{id:"print",label:"Print",icon:"layers"},{id:"fit",label:"Fit",icon:"fit"},{id:"build",label:"BOM & Build",icon:"bom"},{id:"check",label:"Checks",icon:"check"},{id:"change",label:"Changes",icon:"changes"},{id:"guide",label:"Guides",icon:"guide"}];function Of(i){try{return localStorage.getItem(i)}catch{return null}}function Bf(i,t){try{t===null?localStorage.removeItem(i):localStorage.setItem(i,t)}catch{}}function qr(i){return i?i==="cost"||i==="build"||i==="bom"?"build":i==="checks"||i==="check"?"check":i==="changes"||i==="change"?"change":i==="guides"||i==="guide"?"guide":["parts","3d","print","fit"].includes(i)?i:"parts":"parts"}function Iw(i,t,e={}){Et(i);let n=new ul(t,150),s={themePref:Of(Uf)||"auto",status:{state:"connected",reason:""},hostName:e.hostName||"Mac",projects:[],projectHandle:null,partsData:{sections:[],all:[],total:0},checksData:{checks:[],counts:{total:0,pass:0,fail:0,measuring:0,unmeasured:0}},currentView:{view:"parts"},lastModelPart:null,followMac:!1,macView:null,sidebarOpen:!0,inspectorOpen:!1,inspectorUserOverride:null,moreSheetOpen:!1,devicePopoverOpen:!1,confirmUnpair:!1,pwaDismissed:Of(Ff)==="1",loadingInitial:!0},r=typeof window<"u"&&window.matchMedia?window.matchMedia("(prefers-color-scheme: dark)"):{matches:!1,addEventListener:()=>{},removeEventListener:()=>{}};function a(){return s.themePref==="dark"?"dark":s.themePref==="light"?"light":r.matches?"dark":"light"}let o=g("div",{class:"bc-shell"});i.appendChild(o);let l=Mf(o),c={tunnel:t,session:e,assets:n,toast:l,getEffectiveTheme:a,navigate:(N,Z={})=>z(N,Z),openOnMac:N=>me(N),onChecksUpdated:N=>{s.checksData=N,k(),pe()},onSolidsChanged:N=>{y.setSolids(N)},onClose:()=>{s.inspectorOpen=!1,s.inspectorUserOverride=!1,Dt()},stage3d:null},h=Nf(c);c.stage3d=h;let d=If(c),u=Lf(c),m=Cf(c),p=wf(c),x=Tf(c),f=Ef(c),_=Rf(c),y=Pf(c),w={"3d":h.el,parts:d.el,print:u.el,fit:m.el,build:p.el,check:x.el,change:f.el,guide:_.el},M=g("button",{class:"bc-icon-btn bc-desktop-only",type:"button",title:"Toggle sidebar","aria-label":"Toggle sidebar",onClick:()=>{s.sidebarOpen=!s.sidebarOpen,Dt()}},wt("sidebar",16)),A=g("select",{class:"bc-project-select","aria-label":"Active Mac project",onChange:()=>{let N=A.value;N&&N!==s.projectHandle&&et(N)}}),C=g("span",{class:"bc-project-count bc-num"}),v=g("div",{class:"bc-project-switcher"},A,C),b=g("button",{class:"bc-pill-toggle bc-desktop-only",type:"button",title:"Automatically follow the active tab on your Mac","aria-pressed":"false",onClick:()=>pt()},g("span",{class:"bc-follow-dot","aria-hidden":"true"}),g("span",null,"Follow Mac")),D=g("button",{class:"bc-mac-now hidden bc-desktop-only",type:"button",title:"Jump to the view currently open on your Mac",onClick:()=>{s.macView&&$(s.macView)}}),E=g("button",{class:"bc-btn bc-btn--sm bc-desktop-only",type:"button",title:"Open current view in Bomcad on your Mac",onClick:()=>me(s.currentView)},wt("mac",14),g("span",{class:"bc-btn-label"},"Open on Mac")),P=g("span",{class:"bc-conn-dot is-connected","aria-hidden":"true"}),I=g("span",{class:"bc-conn-text"},`Connected \xB7 ${s.hostName}`),F=g("button",{class:"bc-conn-pill",type:"button",title:"Connection & device settings",onClick:N=>{N.stopPropagation(),de()}},P,I),L=g("button",{class:"bc-icon-btn",type:"button",title:"Toggle Light / Dark theme","aria-label":"Toggle theme",onClick:()=>jt()},wt("moon",16)),V=g("button",{class:"bc-icon-btn",type:"button",title:"Toggle Inspector","aria-label":"Toggle Inspector",onClick:()=>{s.inspectorOpen=!s.inspectorOpen,s.inspectorUserOverride=s.inspectorOpen,Dt()}},wt("inspector",16)),G=g("div",{class:"bc-glass bc-popover bc-device-popover hidden",role:"dialog","aria-label":"Device settings",onClick:N=>N.stopPropagation()}),H=g("div",{class:"bc-popover-anchor"},F,G),st=g("header",{class:"bc-topbar"},g("div",{class:"bc-topbar-left"},M,g("button",{class:"bc-brand-btn",type:"button",title:"Bomcad Home",onClick:()=>z({view:"parts"})},uh(22)),v,D),g("div",{class:"bc-topbar-right"},b,E,H,L,V)),q=g("div",{class:"bc-conn-banner hidden",role:"alert"}),Q=g("div",{class:"bc-pwa-banner hidden"}),it=g("nav",{class:"bc-nav-places","aria-label":"Project places"}),St=g("div",{class:"bc-nav-parts"}),Ot=g("aside",{class:"bc-sidebar"},it,St),tt=g("p",null,`Connected securely to ${s.hostName}. As soon as you open a project folder in Bomcad for Mac, it will appear here automatically.`),dt=g("div",{class:"bc-empty-screen hidden"},uh(52),g("h1",null,"Open a project in Bomcad on your Mac"),tt,g("button",{class:"bc-btn bc-btn--primary",type:"button",onClick:()=>ct({showToast:!0})},wt("refresh",15),"Check again")),Mt=g("main",{class:"bc-main"},dt,h.el,d.el,u.el,m.el,p.el,x.el,f.el,_.el),Pt=g("div",{class:"bc-backdrop hidden",onClick:()=>{s.inspectorOpen=!1,s.moreSheetOpen=!1,Dt(),Xt()}}),gt=g("div",{class:"bc-body"},Ot,Mt,y.el,Pt),Bt=g("nav",{class:"bc-mobile-bar","aria-label":"Primary navigation"}),oe=g("div",{class:"bc-glass bc-more-sheet hidden",role:"dialog","aria-label":"More workspaces"});o.append(st,q,Q,gt,Bt,oe);function It(){let N=a();o.dataset.theme=N,document.documentElement.dataset.theme=N,h.setTheme(N),Et(L),L.appendChild(wt(N==="dark"?"sun":"moon",16)),L.title=N==="dark"?"Switch to Light appearance":"Switch to Dark appearance"}function jt(){let N=a()==="dark"?"light":"dark";s.themePref=N,Bf(Uf,N),It()}let Kt=()=>{s.themePref==="auto"&&It()};r.addEventListener?.("change",Kt);function Dt(){o.classList.toggle("is-sidebar-collapsed",!s.sidebarOpen),o.classList.toggle("is-inspector-open",s.inspectorOpen),V.classList.toggle("is-active",s.inspectorOpen);let Z=typeof window<"u"&&window.innerWidth<860&&(s.inspectorOpen||s.moreSheetOpen);Pt.classList.toggle("hidden",!Z)}function de(){s.devicePopoverOpen=!s.devicePopoverOpen,s.confirmUnpair=!1,ne()}function ne(){if(G.classList.toggle("hidden",!s.devicePopoverOpen),!s.devicePopoverOpen)return;Et(G);let N=!e.isStandalone&&e.canInstallPwa?g("button",{class:"bc-btn bc-btn--primary bc-btn--full",type:"button",onClick:async()=>{await e.promptInstallPwa?.()&&(l("App install started","good"),s.devicePopoverOpen=!1,ne())}},wt("download",14),"Install as App"):!e.isStandalone&&e.isIOS?g("div",{class:"bc-ios-hint"},wt("share",14),g("span",null,"Add to Home Screen: tap Share in Safari, then Add to Home Screen.")):null,Z=s.confirmUnpair?g("div",{class:"bc-confirm-box"},g("p",null,`Forget ${s.hostName}? You will need a fresh pairing link from your Mac to reconnect.`),g("div",{class:"bc-confirm-actions"},g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:()=>{s.confirmUnpair=!1,ne()}},"Cancel"),g("button",{class:"bc-btn bc-btn--danger bc-btn--sm",type:"button",onClick:()=>{s.devicePopoverOpen=!1,t.unpair?.()}},"Forget this Mac"))):g("button",{class:"bc-btn bc-btn--danger-ghost bc-btn--full",type:"button",onClick:()=>{s.confirmUnpair=!0,ne()}},"Forget this Mac");G.append(g("div",{class:"bc-popover-head"},g("strong",null,s.hostName),g("span",{class:`bc-status-badge bc-status-badge--${Re()}`},ve())),g("dl",{class:"bc-kv-list bc-kv-list--compact"},Se("Device",e.label||"Paired device"),e.prefix?Se("Key",e.prefix,!0):null,e.appVersion?Se("Bomcad",`v${e.appVersion}`,!0):null),N,g("button",{class:"bc-btn bc-btn--full",type:"button",onClick:()=>{t.reconnect?.(),l("Reconnecting to Mac\u2026"),s.devicePopoverOpen=!1,ne()}},wt("refresh",14),"Reconnect"),Z)}function Se(N,Z,K=!1){return g("div",{class:"bc-kv-inline"},g("dt",{class:"bc-kv-label"},N),g("dd",{class:`bc-kv-val ${K?"bc-mono":""}`},Z))}function le(){if(s.pwaDismissed||e.isStandalone||!e.canInstallPwa&&!e.isIOS){Q.classList.add("hidden");return}Et(Q);let N=e.canInstallPwa?"Install Bomcad Remote for full-screen CAD inspection and instant launch.":"For full-screen mode on iPhone/iPad, tap Share \u2197 then Add to Home Screen.";Q.append(g("div",{class:"bc-pwa-copy"},wt("sparkles",15),g("span",null,N)),g("div",{class:"bc-pwa-actions"},e.canInstallPwa?g("button",{class:"bc-btn bc-btn--primary bc-btn--sm",type:"button",onClick:async()=>{await e.promptInstallPwa?.()&&(s.pwaDismissed=!0,Q.classList.add("hidden"))}},"Install App"):null,g("button",{class:"bc-icon-btn bc-icon-btn--xs",type:"button","aria-label":"Dismiss install prompt",onClick:()=>{s.pwaDismissed=!0,Bf(Ff,"1"),Q.classList.add("hidden")}},wt("close",14)))),Q.classList.remove("hidden")}function Re(){let N=s.status.state;return N==="connected"?"good":N==="reconnecting"?"warn":"bad"}function ve(){let N=s.status.state;return N==="connected"?"Connected":N==="reconnecting"?"Reconnecting\u2026":N==="revoked"?"Revoked":"Offline"}function Me(){let N=s.status.state;if(P.className=`bc-conn-dot is-${N}`,I.textContent=N==="connected"?`Connected \xB7 ${s.hostName}`:ve(),tt.textContent=`Connected securely to ${s.hostName}. As soon as you open a project folder in Bomcad for Mac, it will appear here automatically.`,N==="connected")q.classList.add("hidden"),Et(q);else{Et(q);let Z=N==="revoked";q.className=`bc-conn-banner is-${N}`,q.append(g("div",{class:"bc-conn-banner-msg"},wt("warning",15),g("span",null,Z?s.status.reason||"Access was revoked on the Mac.":N==="reconnecting"?`Reconnecting to ${s.hostName}\u2026`:s.status.reason||`${s.hostName} is offline.`)),Z?g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:()=>t.unpair?.()},"Pair Again"):g("button",{class:"bc-btn bc-btn--sm",type:"button",onClick:()=>t.reconnect?.()},"Retry"))}s.devicePopoverOpen&&ne()}function we(){return s.projects.find(N=>N.handle===s.projectHandle)||null}function Ee(){if(Et(A),!s.projects.length){A.appendChild(g("option",{value:""},"No open projects")),A.disabled=!0,C.textContent="0";return}A.disabled=!1;for(let N of s.projects)A.appendChild(g("option",{value:N.handle,selected:N.handle===s.projectHandle},N.name));C.textContent=String(s.projects.length)}function k(){Et(it),Et(St);let N=we(),Z=qr(s.currentView?.view),K=s.checksData.counts.fail||N?.standing?.fail||0,lt=s.checksData.counts.total||N?.standing?.checks||0,ft={parts:s.partsData.total||N?.counts?.parts||0,"3d":s.partsData.all.filter(at=>at.views.includes("3d")).length||N?.counts?.with_model||0,print:s.partsData.all.filter(at=>at.marks.print||at.views.includes("print")).length||N?.counts?.with_print||0,fit:N?.counts?.fits||0,build:0,check:lt,change:N?.counts?.changes||0,guide:N?.counts?.guides||0};for(let at of Wv){let At=Z===at.id,kt=ft[at.id]||0,xt=at.id==="check"&&K>0;it.appendChild(g("button",{class:`bc-nav-item ${At?"is-active":""}`,type:"button",disabled:!N,"aria-current":At?"page":null,onClick:()=>S(at.id)},wt(at.icon,16),g("span",{class:"bc-nav-label"},at.label),xt?g("span",{class:"bc-dot-fail",title:`${K} failing`}):null,kt>0?g("span",{class:"bc-nav-count bc-num"},String(kt)):null))}let Nt=s.partsData.all.filter(at=>at.views.length>0);if(N&&Nt.length>0){St.appendChild(g("div",{class:"bc-nav-section-head"},"Quick Jump"));let at=g("div",{class:"bc-quick-parts"});for(let At of Nt.slice(0,28)){let kt=s.currentView?.name===At.name&&["3d","print","fit"].includes(Z);at.appendChild(g("button",{class:`bc-quick-part ${kt?"is-active":""}`,type:"button",onClick:()=>z(pl(At),{part:At})},g("span",{class:"bc-quick-part-name"},At.title),At.marks.failing?g("span",{class:"bc-dot-fail"}):null))}St.appendChild(at)}}function pe(){Et(Bt);let N=we(),Z=qr(s.currentView?.view),K=s.checksData.counts.fail||N?.standing?.fail||0,lt=[{id:"3d",label:"3D",icon:"cube"},{id:"parts",label:"Parts",icon:"grid"},{id:"check",label:"Checks",icon:"check",badge:K>0},{id:"build",label:"BOM",icon:"bom"},{id:"more",label:"More",icon:"more"}];for(let ft of lt){let Nt=ft.id==="more"?s.moreSheetOpen||["print","fit","change","guide"].includes(Z):Z===ft.id;Bt.appendChild(g("button",{class:`bc-mob-tab ${Nt?"is-active":""}`,type:"button",disabled:!N&&ft.id!=="more",onClick:()=>{ft.id==="more"?(s.moreSheetOpen=!s.moreSheetOpen,s.moreSheetOpen&&(s.inspectorOpen=!1),Xt(),Dt()):(s.moreSheetOpen=!1,Xt(),S(ft.id))}},g("span",{class:"bc-mob-icon-wrap"},wt(ft.icon,20),ft.badge?g("span",{class:"bc-dot-fail bc-dot-fail--corner"}):null),g("span",{class:"bc-mob-label"},ft.label)))}}function Xt(){if(oe.classList.toggle("hidden",!s.moreSheetOpen),!s.moreSheetOpen)return;Et(oe);let N=qr(s.currentView?.view),Z=[{id:"print",label:"Print Preview",icon:"layers"},{id:"fit",label:"Fit & Clearance",icon:"fit"},{id:"change",label:"Changes & Diffs",icon:"changes"},{id:"guide",label:"Guides & PDFs",icon:"guide"}];oe.append(g("div",{class:"bc-sheet-handle"},g("span",{class:"bc-sheet-pill"})),g("div",{class:"bc-more-grid"},...Z.map(K=>g("button",{class:`bc-more-tile ${N===K.id?"is-active":""}`,type:"button",onClick:()=>{s.moreSheetOpen=!1,Xt(),Dt(),S(K.id)}},wt(K.icon,20),g("span",null,K.label)))),g("div",{class:"bc-more-actions"},g("button",{class:"bc-btn bc-btn--full",type:"button",onClick:()=>{s.moreSheetOpen=!1,s.inspectorOpen=!0,Xt(),Dt()}},wt("inspector",16),"Open Inspector"),g("button",{class:`bc-btn bc-btn--full ${s.followMac?"bc-btn--primary":""}`,type:"button",onClick:()=>{pt(),Xt()}},wt("mac",16),s.followMac?"Following Mac (On)":"Follow Mac Tab"),g("button",{class:"bc-btn bc-btn--full",type:"button",onClick:()=>{s.moreSheetOpen=!1,Xt(),Dt(),me(s.currentView)}},wt("external",16),"Open Current View on Mac")))}function ie(){if(!s.macView?.title){D.classList.add("hidden");return}Et(D),D.append(wt("mac",13),g("span",{class:"bc-mac-now-text"},`On Mac: ${s.macView.title}`)),D.classList.remove("hidden")}function pt(){s.followMac=!s.followMac,b.classList.toggle("is-active",s.followMac),b.setAttribute("aria-pressed",String(s.followMac)),l(s.followMac?"Following active Mac tab":"Stopped following Mac tab"),s.followMac&&s.macView&&$(s.macView)}async function me(N){if(!s.projectHandle||!N){l("No active view to open on Mac","warn");return}try{await t.call("mac.open",{project:s.projectHandle,view:N}),l(`Opened on ${s.hostName}`,"good")}catch(Z){l(`Could not open on Mac: ${Z?.message||Z}`,"bad")}}async function $(N){if(!(!N?.project||!N?.view)){if(N.project!==s.projectHandle&&s.projects.some(Z=>Z.handle===N.project)){await et(N.project,{initialView:N.view});return}await z(N.view)}}function rt(N){let Z=!!s.projectHandle;dt.classList.toggle("hidden",Z||s.loadingInitial);for(let[K,lt]of Object.entries(w))lt.classList.toggle("hidden",!Z||K!==N)}function R(N){return N&&s.partsData.all.find(Z=>Z.name===N)||null}function S(N){if(s.projectHandle){if(N==="3d"){let Z=s.lastModelPart||s.partsData.all.find(K=>K.views.includes("3d"))||null;z(Z?{view:"3d",name:Z.name}:{view:"3d"},{part:Z});return}if(N==="print"){let Z=s.partsData.all.find(K=>K.marks.print||K.views.includes("print"));z(Z?{view:"print",name:Z.name}:{view:"print"});return}if(N==="fit"){z({view:"fit"});return}z({view:N})}}async function z(N,{part:Z=null,force:K=!1}={}){if(!s.projectHandle){rt("parts");return}let lt=qr(N?.view),ft={...N,view:N?.view||lt};s.currentView=ft;let Nt=Z||(ft.name?R(ft.name):null);Nt&&Nt.views.includes("3d")&&(s.lastModelPart=Nt),rt(lt);let at=typeof window<"u"&&window.innerWidth>=1120,At=lt==="3d"||lt==="print"||lt==="fit";at&&s.inspectorUserOverride===null&&(s.inspectorOpen=At,Dt()),k(),pe(),y.load(s.projectHandle,ft);let kt=s.partsData.all.filter(xt=>xt.marks.print||xt.views.includes("print"));switch(lt){case"3d":await h.load(s.projectHandle,ft,Nt,{force:K});break;case"parts":await d.load(s.projectHandle,{partsData:K?null:s.partsData});break;case"print":await u.load(s.projectHandle,ft,{printableParts:kt,force:K});break;case"fit":await m.load(s.projectHandle,ft,{checksData:s.checksData,partsData:s.partsData,force:K});break;case"build":await p.load(s.projectHandle,ft);break;case"check":await x.load(s.projectHandle,{checksData:K?null:s.checksData,force:K});break;case"change":await f.load(s.projectHandle,ft);break;case"guide":await _.load(s.projectHandle,ft);break}}async function ot(N){let[Z,K]=await Promise.all([t.call("parts.list",ce({project:N})).catch(()=>({sections:[]})),t.call("checks.list",ce({project:N})).catch(()=>({checks:[]}))]);s.partsData=fl(Z),s.checksData=Vs(K),s.lastModelPart=s.partsData.all.find(lt=>lt.views.includes("3d"))||null,k(),pe()}async function et(N,{initialView:Z=null}={}){if(s.projectHandle=N,s.lastModelPart=null,Ee(),k(),pe(),!N){rt("parts"),y.load(null,null);return}await ot(N),Z?await z(Z):s.lastModelPart&&s.partsData.total<=2?await z({view:"3d",name:s.lastModelPart.name},{part:s.lastModelPart}):await z({view:"parts"})}async function ct({showToast:N=!1}={}){try{let Z=await t.call("projects.list",{}),K=oh(Z);if(s.loadingInitial=!1,s.projects=K.projects,K.hostName&&(s.hostName=K.hostName),K.active&&(s.macView=K.active,ie()),Me(),Ee(),!s.projects.length){s.projectHandle=null,rt("parts"),k(),pe(),N&&l("No projects open on Mac yet");return}if(s.projects.some(ft=>ft.handle===s.projectHandle))k(),pe();else{let ft=K.active?.project&&s.projects.some(at=>at.handle===K.active.project)?K.active.project:s.projects[0].handle,Nt=K.active?.project===ft&&K.active?.view?K.active.view:null;await et(ft,{initialView:Nt})}}catch(Z){s.loadingInitial=!1,l(`Could not load projects: ${Z?.message||Z}`,"bad")}}let ht=t.onEvent?.(N=>{if(!(!N||typeof N!="object"))switch(N.event){case"projects.changed":{let Z=oh({projects:N.projects});s.projects=Z.projects,Ee(),s.projects.length?s.projects.some(K=>K.handle===s.projectHandle)?(k(),pe()):et(s.projects[0].handle):(s.projectHandle=null,rt("parts"),k(),pe());break}case"project.changed":{if(N.project!==s.projectHandle)return;n.invalidatePrefix("/api/"),h.invalidateCache(),l("Project updated on Mac"),ot(s.projectHandle).then(()=>{z(s.currentView,{force:!0})});break}case"checks.changed":{if(N.project!==s.projectHandle)return;t.call("checks.list",ce({project:s.projectHandle})).then(Z=>{s.checksData=Vs(Z),k(),pe(),qr(s.currentView?.view)==="check"&&x.load(s.projectHandle,{checksData:s.checksData})}).catch(()=>{});break}case"thumb.ready":{N.project&&N.name&&d.onThumbReady(N.project,N.name);break}case"mac.view":{s.macView={project:N.project,view:N.view,title:N.title||N.view?.name||N.view?.view},ie(),s.followMac&&$(s.macView);break}case"session.revoked":{s.status={state:"revoked",reason:N.reason||"Access was revoked on the Mac."},Me();break}}}),J=t.onStatus?.(N=>{if(!N)return;let Z=s.status.state;s.status={state:N.state||"offline",reason:N.reason||""},Me(),Z!=="connected"&&s.status.state==="connected"&&(l(`Reconnected to ${s.hostName}`,"good"),ct())}),j=()=>{s.devicePopoverOpen&&(s.devicePopoverOpen=!1,s.confirmUnpair=!1,ne())},ut=typeof window<"u"&&window.innerWidth<860,U=()=>{let N=typeof window<"u"&&window.innerWidth<860;N&&!ut&&(s.inspectorOpen=!1,s.moreSheetOpen=!1,Xt()),ut=N,Dt()};document.addEventListener("click",j),window.addEventListener("resize",U),It(),Me(),le(),Ee(),k(),pe(),Dt(),ct();function nt(){ht?.(),J?.(),r.removeEventListener?.("change",Kt),document.removeEventListener("click",j),window.removeEventListener("resize",U),h.destroy(),d.destroy(),u.destroy(),n.clear(),Et(i)}return nt.unmount=nt,nt}export{Iw as mount};
/**
 * @license
 * Copyright 2010-2026 Three.js Authors
 * SPDX-License-Identifier: MIT
 */
