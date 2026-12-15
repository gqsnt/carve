// A static seascape. Palette values below are defined in display space.
@group(0) @binding(0) var<uniform> frame: vec4f;

struct Out {
    @builtin(position) clip:vec4f,
    @location(0) uv:vec2f,
    @location(1) albedo:vec3f,
    @location(2) world:vec3f,
    @location(3) @interpolate(flat) kind:f32,
}
@vertex
fn vs(@location(0) p:vec3f,@location(1) uv:vec2f,@location(2) rgb:vec4f,@location(3) k:f32)->Out {
    var o:Out;
    let aspect=frame.x/frame.y;
    o.clip=vec4f(p.xy*vec2f(1.8/aspect,1.8)+p.z*vec2f(0.315,0.06),0.1,p.z);
    if k==0. {o.clip=vec4f(p.xy,0.,1.);}
    o.uv=uv;
    o.albedo=rgb.rgb;
    o.world=p;
    o.kind=k;
    return o;
}

fn hash(p:vec2f)->f32 {
    var q=fract(vec3f(p.xyx)*vec3f(0.1031,0.103,0.0973));
    q+=dot(q,q.yzx+33.33);
    return fract((q.x+q.y)*q.z);
}
fn value(p:vec2f)->f32 {
    let i=floor(p);
    let r=fract(p);
    let t=r*r*(3.-2.*r);
    return mix(mix(hash(i),hash(i+vec2f(1,0)),t.x),
        mix(hash(i+vec2f(0,1)),hash(i+vec2f(1,1)),t.x),t.y);
}
fn ridge(x:f32,seed:f32)->f32 {
    var p=vec2f(x,seed);
    let n=vec4f(value(p),value(p*2.7),value(p*8.15),value(p*27.));
    return dot(n,vec4f(.53,.27,.15,.05));
}
fn sky(p:vec2f,pixel:f32)->vec3f {
    let t=clamp(p.y*2.12,0.,1.);
    let sun=vec2f(.023,.289);
    let d=distance(p,sun);
    let sun_path=abs(p.x-sun.x);
    let hot=vec3f(1.,.75,.48);
    var c=mix(vec3f(.073,.21,.38),vec3f(.23,.59,.73),smoothstep(-.2,.72,t));
    c=mix(c,vec3f(.96,.75,.66),smoothstep(.38,1.1,t));
    c=mix(c,vec3f(1.,.65,.43),.75*exp(-5.*d));
    c+=vec3f(.64,.23,.04)*exp(-9.*d);
    c=mix(c,vec3f(1.,.975,.795),1.-smoothstep(.095-pixel,.095+pixel,d));
    // Broad, wind-sheared bands catch warm light.
    let streak=vec2f(p.x*3.1,p.y*23.+1.8*p.x);
    let cloud=value(streak)+.42*value(streak*2.13)+.18*value(streak*4.2);
    let mask=smoothstep(.86,1.24,cloud)*smoothstep(.0,.32,p.y);
    c=mix(c,vec3f(1.,.855,.71),mask*.65);
    let land=abs(p.x-.04);
    let horizon=.47;
    let shore=horizon+.012;
    let depth=max(p.y-horizon,0.);
    if depth>0. {
        let w=vec2f(p.x*24.,depth*680.)/(.25+depth*3.7);
        let waves=value(w)+.5*value(w*vec2f(2.1,3.8));
        let wake=(1.-smoothstep(.0,.12+.38*depth,sun_path))*(1.-smoothstep(.0,.34,depth));
        c=mix(vec3f(.32,.68,.77),vec3f(.016,.14,.27),sqrt(depth*1.72));
        c+=vec3f(.04,.16,.17)*(waves-.6);
        c=mix(c,vec3f(.99,.74,.53),.54*wake);
        c=mix(c,vec3f(1.,.95,.79),smoothstep(1.-.52*wake,1.3-.52*wake,waves)*wake);
        c+=vec3f(.08,.14,.14)*smoothstep(1.,1.43,waves);
    }
    for(var i=0;i<4;i+=1) {
        let layer=f32(i);
        let x=p.x+(1.+layer)*3.747;
        let edge=land*(.13+.078*layer);
        let n=ridge(x*3.3,layer+71.)-.45;
        let h=.476+.058*layer-edge-n*(.19+.03*layer);
        let base=shore+.029*layer*layer+.006*value(vec2f(10.*x,30.));
        if p.y>h-pixel && p.y<base {
            let face=value(vec2f(x*26.+p.y*7.,2.+.55*layer))*.4+value(vec2f(x*66.+p.y*7.,11.))*.19;
            let sunlit=1.-smoothstep(.08,.66,land);
            var col=mix(vec3f(.54,.56,.67),vec3f(.035,.168,.267),layer*.32);
            col+=vec3f(.31,.1,.036)*sunlit;
            col+=vec3f(.17,.14,.12)*(face-.28);
            col+=vec3f(.04,.12,.13)*smoothstep(h,h+.29,p.y);
            c=mix(c,col,smoothstep(h-pixel,h+pixel,p.y));
        }
    }
    return c;
}

fn soft_line(t:f32,foot:f32)->f32 {
    let d=abs(fract(t+.5)-.5);
    return (1.-smoothstep(.0,.002+foot,d))*(1.-smoothstep(.14,.55,foot));
}

@fragment
fn fs(i:Out)->@location(0) vec4f {
    let st=i.clip.xy/frame.xy;
    let p=vec2f((st.x-.6575)*frame.x/frame.y,st.y);
    let px=1./frame.y;
    let g=i.uv*vec2f(3.0,.62);
    let foot=fwidth(g);
    var c=vec3f(0.);
    if i.kind==0. {
        c=sky(p,px);
    } else {
        c=i.albedo;
        if i.kind==1. {
            let line=max(soft_line(g.x-.02,foot.x),soft_line(g.y,foot.y));
            let pane=hash(floor(g+vec2f(-.02,0.)));
            let joint=smoothstep(.06,.095,i.uv.x)*(1.-smoothstep(.86,.917,i.uv.x));
            c*=.93+.064*pane+.038*joint;
            c*=1.-line*.27;
            let sheen=exp(-6.*abs(p.x-.016));
            c+=vec3f(.07,.04,.01)*sheen;
            c=mix(c,vec3f(.045,.15,.24),.32*smoothstep(.65,1.,i.uv.x));
        } else if i.kind==4. {
            c*=.75+.25*i.uv.x-.15*soft_line(g.y,foot.y);
        }
        let altitude=smoothstep(-7.,.5,i.world.y);
        let haze=1.-exp(-.009*max(i.world.z-3.,0.));
        c*=.75+.26*altitude;
        if i.kind==3. {c=i.albedo;}
        c=mix(c,vec3f(.91,.735,.66),haze);
    }
    // A soft matte holds the left column without a visible panel edge.
    let edge=smoothstep(.18,.607,st.x+.044*(1.-st.y));
    let floor_fade=1.-.79*smoothstep(.675,1.05,st.y);
    let tone=mix(vec3f(.018,.049,.097),vec3f(.06,.131,.207),.92*(1.-st.y));
    c=mix(tone,c,(.10+.9*edge)*floor_fade);
    c+=(hash(i.clip.xy)-.5)*.013;
    c=clamp(c,vec3f(0.),vec3f(1.));
    let linear=select(c/12.92,pow((c+.055)/1.055,vec3f(2.4)),c>vec3f(.04045));
    return vec4f(linear,1.);
}
