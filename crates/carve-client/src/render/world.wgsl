struct Frame {
    clip: mat4x4f,
    eye: vec4f,
    sun: vec4f,
    fog: vec4f,
    distance: vec4f,
    sky_fog: vec4f,
    sky_distance: vec4f,
    render_flags: vec4u, // fullbright, no fog, slope tint, reserved
}
struct Paint {
    tint: vec4f,
    params: vec4u,
    u: vec4f, v: vec4f,
    u2: vec4f, v2: vec4f,
}
@group(0) @binding(0) var<uniform> view: Frame;
@group(0) @binding(1) var<storage, read> paints: array<Paint>;
@group(0) @binding(2) var charts: texture_2d<f32>;
@group(0) @binding(3) var wrap: sampler;
@group(0) @binding(4) var edge: sampler;
// Scalar fields keep the same 36-byte stride as the CPU record.
struct Vertex {
    x:f32, y:f32, z:f32, u:f32, v:f32, s:f32, t:f32, n:u32, id:u32,
}
struct Placement {
    x:vec4f, y:vec4f, z:vec4f, info:vec4u,
}
@group(0) @binding(5) var<storage, read> geometry: array<Vertex>;
@group(0) @binding(6) var<storage, read> placements: array<Placement>;
@group(0) @binding(7) var correction: texture_3d<f32>;
@group(1) @binding(0) var base: texture_2d_array<f32>;
@group(2) @binding(0) var detail: texture_2d_array<f32>;

@group(3) @binding(0) var alpha1: texture_2d_array<f32>;
@group(3) @binding(1) var alpha2: texture_2d_array<f32>;
@group(3) @binding(2) var alpha3: texture_2d_array<f32>;
@group(3) @binding(3) var alpha4: texture_2d_array<f32>;
@group(3) @binding(4) var alpha5: texture_2d_array<f32>;
@group(3) @binding(5) var alpha6: texture_2d_array<f32>;
@group(3) @binding(6) var alpha7: texture_2d_array<f32>;
@group(3) @binding(7) var alpha8: texture_2d_array<f32>;

struct Varying {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) uv: vec4f,
    @location(2) light: vec2f,
    @location(3) normal: vec4f,
    @location(4) @interpolate(flat) params: vec4u,
    @location(5) @interpolate(flat) tint: vec4f,
}
const BACKDROP = 65536u;
const DISTANT = 131072u;
const BENEATH = 262144u;
const ONE_SIDED = 524288u;
const SINGLE_SIDED = 268435456u;

// Keep layout-decorated records out of SPIR-V Function storage (wgpu#7696).
fn project_vertex(v:Vertex, position:vec3f, normal:vec4f, id:u32, opacity:f32) -> Varying {
    let paint = paints[id & 65535u];
    let tc = vec3f(v.u,v.v,1.);
    let uv = vec4f(dot(tc,paint.u.xyz),dot(tc,paint.v.xyz),dot(tc,paint.u2.xyz),dot(tc,paint.v2.xyz));
    var clip = view.clip * vec4f(position,select(1.,0.,(id & BACKDROP)!=0u));
    if (id & DISTANT)!=0u { clip.z *= 0.0001; }
    var params = paint.params;
    params.z |= id & 0xffff0000u;
    let tint=vec4f(paint.tint.rgb,paint.tint.a*opacity);
    return Varying(clip,position,uv,vec2f(v.s,v.t),normal,params,tint);
}

@vertex
fn vs(@builtin(vertex_index) key:u32) -> Varying {
    if key>=0x01000000u {
        let inst=placements[(key-0x01000000u)>>16u];
        let v=geometry[inst.info.x+(key&65535u)];
        let pt=vec4f(v.x,v.y,v.z,1.);
        let position=vec3f(dot(inst.x,pt),dot(inst.y,pt),dot(inst.z,pt));
        let packed=unpack4x8snorm(v.n);
        let n=packed.xyz;
        let normal=vec4f(normalize(vec3f(dot(inst.x.xyz,n),dot(inst.y.xyz,n),dot(inst.z.xyz,n))),packed.w);
        var opacity=1.;
        if inst.info.w!=0u {
            let limits=bitcast<vec2f>(inst.info.zw);
            let d=distance(view.eye.xyz,vec3f(inst.x.w,inst.y.w,inst.z.w));
            opacity=clamp((limits.y-d)/(limits.y-limits.x),0.,1.);
        }
        return project_vertex(v,position,normal,v.id|inst.info.y,opacity);
    }
    let v=geometry[key];
    return project_vertex(v,vec3f(v.x,v.y,v.z),unpack4x8snorm(v.n),v.id,1.);
}

fn sky(d:vec3f)->vec3f {
    let h = smoothstep(-0.15,0.82,d.z);
    let glow = max(dot(d,view.sun.xyz),0.);
    return mix(vec3f(0.74,0.84,0.91),vec3f(0.091,0.29,0.56),h)
        + vec3f(1.,0.87,0.66)*(0.23*pow(glow,12.)+0.56*pow(glow,350.));
}

fn grid(w:vec3f,n:vec3f,grad:vec3f)->f32{
    let f = abs(fract(w-0.5)-0.5);
    let edges = (1.-smoothstep(grad*0.15,grad*1.04,f)) *
        (1.-smoothstep(vec3f(0.035),vec3f(0.12),grad)) * (1.-abs(n));
    return max(edges.x,max(edges.y,edges.z));
}

// Original procedural surfaces. Project the pattern in world units so
// adjacent brushes and sloped faces do not change scale at a UV seam.
fn architecture(base_color:vec3f, semantic:u32, p:vec3f, n:vec3f, d:vec3f, g:vec3f)->vec3f{
    let tile=grid(p/128.,n,g*0.75);
    let fresnel=pow(1.-clamp(abs(dot(n,d)),0.,1.),3.);
    let close=1.-smoothstep(0.012,0.07,max(g.x,max(g.y,g.z)));
    let course=select(p.x,p.y,abs(n.x)>abs(n.y));
    let up=select(p.z,select(p.y,p.x,abs(n.x)>abs(n.y)),abs(n.z)>0.88);
    let grain=sin(up*1.7+1.4*sin(0.13*course+up*0.02))*close;
    let trim=semantic==1u;
    let slope=n.z>0.06 && n.z<0.7;
    var c=base_color;
    if semantic==4u {
        let boards=grid(p/vec3f(128.,24.,16.),n,g*vec3f(0.75,4.,6.));
        c*=vec3f(1.13,0.90,0.71)*(0.98+grain*0.071-0.18*boards);
    }else if semantic==3u {
        c=c*vec3f(0.83,0.96,1.08)*(0.93-0.18*tile+0.03*grain)+vec3f(0.07,0.10,0.13)*fresnel;
    }else if semantic==5u{
        return base_color;
    }else if semantic==8u {
        let marking=smoothstep(0.36,0.45,abs(fract((course+abs(up)*0.4)/36.)-0.5));
        c=mix(c,vec3f(0.96,0.51,0.13),0.38+0.56*close*marking);
    }else if semantic==9u {
        c=mix(c,vec3f(0.20,0.42,0.54),0.4);
    }else if trim{
        c=c*vec3f(1.02,1.07,1.11)+vec3f(0.055,0.097,0.11);
    }else if slope || semantic==0u {
        let edge=grid(p/384.,n,g*0.25);
        c=c*vec3f(0.71,1.04,1.14)*(1.-0.16*tile)+vec3f(0.014,0.055,0.075)+vec3f(0.09,0.25,0.31)*edge;
    }else if semantic==2u {
        let fine=sin(course*0.21+sin(up*0.37))*grain;
        c*=1.-0.13*tile+fine*0.018;
    }
    return c;
}

fn finish(rgb:vec3f)->vec3f{
    // Compress highlights past diffuse white without lifting dark channels.
    let x=max(rgb,vec3f(0.));
    let high=max(x-0.63,vec3f(0.));
    return min(x,vec3f(0.63))+high/(1.+high*2.7);
}

fn primary(sheet:texture_2d_array<f32>,i:Varying,dx:vec2f,dy:vec2f)->vec4f {
    let flags=i.params.z;
    let layer=i32(i.params.x&65535u);
    let uv=i.uv.xy;
    if (flags&BACKDROP)!=0u || (flags&12u)==12u {
        return textureSampleGrad(sheet,edge,uv,layer,dx,dy);
    }
    let pad=0.5/vec2f(textureDimensions(sheet));
    let tc=select(uv,clamp(uv,pad,1.-pad),(vec2u(flags)&vec2u(4,8))!=vec2u(0));
    return textureSampleGrad(sheet,wrap,tc,layer,dx,dy);
}

fn color(i:Varying, texel:vec4f,dx:vec4f,dy:vec4f,grad:vec3f)->vec4f {
    let flags=i.params.z;
    let is_box=(flags&BACKDROP)!=0u;
    let is_sky=(flags&DISTANT)!=0u;
    let textured=(flags&1u)!=0u;
    var image=texel;
    var linear=vec3f(0.);
    var fog_rgb=vec3f(0.);
    var mix_fog=0.;
    var alpha=1.;
    if is_box {
        if textured {
            linear=image.rgb*i.tint.rgb;
        } else {
            linear=sky(normalize(i.world));
        }
    } else {
        if (flags&2u)!=0u{
            let second=textureSampleGrad(detail,wrap,i.uv.zw,i32(i.params.y),dx.zw,dy.zw);
            image=mix(image,second,clamp(i.normal.w,0.,1.));
        }
        if (flags&16u)!=0u && image.a < bitcast<f32>(i.params.w){ discard; }
        let n=i.normal.xyz;
        let v=view.eye.xyz-i.world;
        let eye_distance=length(v);
        let diffuse=max(dot(n,view.sun.xyz),0.);
        let hemi=0.52+0.12*n.z+0.46*diffuse;
        var ambient=vec3f(hemi);
        if view.render_flags.x!=0u {
            // Keep direction and texture detail visible on unlit faces.
            ambient=vec3f(0.78+0.22*hemi);
        } else if i.light.x>=0.{
            let light=textureSampleLevel(charts,edge,i.light,0.).rgb;
            // The UNORM atlas holds sqrt(linear)/2. Four undoes that
            // packing. Exposure is applied once, in linear light. Roll off
            // strong baked illumination before it flattens albedo contrast.
            let irradiance=light*light*(4.*view.eye.w);
            let y=dot(irradiance,vec3f(0.2126,0.7152,0.0722));
            let high=max(y-0.45,0.);
            let scale=(0.45+high/(1.+high*0.82))/max(y,0.45);
            ambient=vec3f(0.075)+irradiance*scale;
        }
        if (flags&32u)!=0u{ambient=vec3f(1.);}
        if (flags&128u)!=0u{ambient=mix(ambient,vec3f(1.),image.a);}
        var c=image.rgb*i.tint.rgb*ambient;
        alpha=i.tint.a*select(1.,image.a,(flags&512u)!=0u);
        if !textured && (flags&64u)==0u {
            c=architecture(i.tint.rgb,(flags>>12u)&15u,i.world,n,v/max(eye_distance,0.01),grad)
                *ambient*(0.87+0.17*hemi);
        }
        if ((flags>>12u)&15u)==5u && (flags&512u)!=0u {
            let sheen=pow(1.-clamp(abs(dot(n,v))/max(eye_distance,0.01),0.,1.),3.);
            c+=vec3f(0.14,0.18,0.22)*sheen;
            alpha+=0.12*sheen*(1.-alpha);
        }
        if (flags&64u)!=0u {
            let d=v/max(eye_distance,0.01);
            // World-space slopes remain continuous across BSP cuts. Fade
            // small waves as the projected footprint grows at the horizon.
            let q=i.world.xy;
            let p=q+vec2f(9.*sin(q.y*0.037+sin(q.x*0.043)),7.*sin(q.x*0.041+sin(q.y*0.062)));
            let waves=vec2f(sin(dot(p,vec2f(0.028,0.071)))+sin(dot(p,vec2f(-0.15,0.12))),
                            sin(dot(p,vec2f(0.064,-0.037)))+sin(dot(p,vec2f(0.21,0.10))));
            let ripple=0.035*(1.-smoothstep(0.04,0.23,max(grad.x,grad.y)));
            let surface=normalize(vec3f(waves*ripple,1.));
            let cosine=clamp(abs(dot(d,surface)),0.,1.);
            let reflection=0.022+0.70*pow(1.-cosine,4.);
            // Below the interface Snell's law limits the path multiplier.
            let path=inverseSqrt(1.-0.5625*(1.-cosine*cosine));
            let body=(1.-pow(1.-alpha,path))*(1.-reflection);
            alpha=body+reflection;
            // Diffuse sky light scattered along the submerged part of the ray.
            let scatter=mix(i.tint.rgb,sky(vec3f(0.,0.,1.)),0.32*body);
            c=(scatter*body+sky(reflect(-d,surface))*reflection)/alpha;
        }
        if view.render_flags.z!=0u && !is_sky && (flags&64u)==0u {
            // Tint only the visible surface. Preserve its texture contrast.
            let ramp=n.z>0. && n.z<0.7;
            let tint=select(select(vec3f(0.42,0.34,0.59),vec3f(0.93,0.67,0.36),n.z>=0.7),
                            vec3f(0.05,0.78,0.76),ramp);
            c=mix(c,tint*(0.24+0.76*dot(c,vec3f(0.2126,0.7152,0.0722))),select(0.13,0.31,ramp));
        }
        let fog=select(view.fog,view.sky_fog,is_sky);
        let range=select(view.distance,view.sky_distance,is_sky);
        fog_rgb=fog.rgb;
        mix_fog=select(clamp((eye_distance-range.x)*range.y,0.,fog.w),0.,(flags&256u)!=0u || view.render_flags.y!=0u);
        linear=finish(c);
    }
    if view.sun.w>0. {
        // Source RGB8 tables are display-referred. Sample between texel
        // centers, then return to linear light before fog and blending.
        let clamped=clamp(linear,vec3f(0.),vec3f(1.));
        let rgb=select(1.055*pow(clamped,vec3f(1./2.4))-0.055,12.92*clamped,clamped<=vec3f(0.0031308));
        let n=vec3f(textureDimensions(correction));
        let out_rgb=textureSampleLevel(correction,edge,(rgb*(n-1.)+0.5)/n,0.).rgb;
        let graded=select(pow((out_rgb+0.055)/1.055,vec3f(2.4)),out_rgb/12.92,out_rgb<=vec3f(0.04045));
        linear=mix(linear,graded,view.sun.w);
    }
    return vec4f(mix(linear,fog_rgb,mix_fog),alpha);
}

@fragment
fn fs(i: Varying, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    if !front && (i.params.z&SINGLE_SIDED)!=0u { discard; }
    let dx=dpdx(i.uv);
    let dy=dpdy(i.uv);
    let grad=max(fwidth(i.world/96.),vec3f(0.00001));
    var image=vec4f(1.);
    if (i.params.z&1u)!=0u {image=primary(base,i,dx.xy,dy.xy);}
    // Opaque draws (including 3D sky) already cover the target. Material
    // alpha can mask a light response, but must never punch through the frame.
    return vec4f(color(i,image,dx,dy,grad).rgb,1.);
}

@fragment
fn translucent(i: Varying, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    // Source BSP polygons wind clockwise. Paired water faces sometimes
    // share a plane normal, so the authored medium chooses the side.
    let flags=i.params.z;
    if !front && (flags&SINGLE_SIDED)!=0u { discard; }
    if (flags&64u)!=0u {
        if (view.eye.z < i.world.z) != ((flags&BENEATH)!=0u) { discard; }
    } else if (flags&ONE_SIDED)!=0u && front { discard; }
    let dx=dpdx(i.uv);
    let dy=dpdy(i.uv);
    let grad=max(fwidth(i.world/96.),vec3f(0.00001));
    var image=vec4f(1.);
    if (i.params.z&1u)!=0u {
        switch (i.params.x>>16u) {
            case 1u: { image=primary(alpha1,i,dx.xy,dy.xy); }
            case 2u: { image=primary(alpha2,i,dx.xy,dy.xy); }
            case 3u: { image=primary(alpha3,i,dx.xy,dy.xy); }
            case 4u: { image=primary(alpha4,i,dx.xy,dy.xy); }
            case 5u: { image=primary(alpha5,i,dx.xy,dy.xy); }
            case 6u: { image=primary(alpha6,i,dx.xy,dy.xy); }
            case 7u: { image=primary(alpha7,i,dx.xy,dy.xy); }
            case 8u: { image=primary(alpha8,i,dx.xy,dy.xy); }
            default: { image=primary(base,i,dx.xy,dy.xy); }
        }
    }
    // Premultiplied normal and additive surfaces may share a draw in
    // depth order. For additive light leave destination weight at one.
    let c=color(i,image,dx,dy,grad);
    var a=clamp(c.a,0.,1.);
    let layers=(flags>>20u)&255u;
    if layers>1u { a=1.-pow(1.-a,f32(layers)); }
    return vec4f(c.rgb*a,select(a,0.,(i.params.z&1024u)!=0u));
}

@vertex
fn portal(@builtin(vertex_index) key:u32)->@builtin(position) vec4f {
    if key>=0x01000000u {
        let inst=placements[(key-0x01000000u)>>16u];
        let v=geometry[inst.info.x+(key&65535u)];
        let pt=vec4f(v.x,v.y,v.z,1.);
        return view.clip*vec4f(dot(inst.x,pt),dot(inst.y,pt),dot(inst.z,pt),1.);
    }
    let v=geometry[key];
    return view.clip*vec4f(v.x,v.y,v.z,1.);
}

@fragment
fn depth()->@location(0) vec4f { return vec4f(0.); }
