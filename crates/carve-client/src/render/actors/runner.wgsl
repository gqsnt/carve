struct Camera {
    clip: mat4x4f,
    eye: vec4f,
    sun: vec4f,
}
@group(0) @binding(0) var<uniform> camera: Camera;

struct Point {
    @builtin(position) clip: vec4f,
    @location(0) color: vec4f,
    @location(1) gaze: vec3f,
    @location(2) normal: vec3f,
    @location(3) fade: f32,
}

// Same ring used for the calves, shoes, visor and every course edge.
// Dynamic array indexing would spill an ArrayStride into Function storage (wgpu#7696).
fn rim(i:u32) -> vec2f {
    const d=0.707107;
    switch i%8u {
        case 0u: { return vec2f(1,0); }
        case 1u: { return vec2f(d,d); }
        case 2u: { return vec2f(0,1); }
        case 3u: { return vec2f(-d,d); }
        case 4u: { return vec2f(-1,0); }
        case 5u: { return vec2f(-d,-d); }
        case 6u: { return vec2f(0,-1); }
        default: { return vec2f(d,-d); }
    }
}

@vertex fn vs(@location(0) a:vec4f, @location(1) b:vec4f,
              @location(2) width:vec4f, @location(3) tint:vec4f,
              @location(4) fade:f32, @builtin(vertex_index) i:u32) -> Point {
    let n=normalize(b.xyz-a.xyz);
    let tangent=cross(n,width.xyz);
    var up=vec3f(0,0,1);
    if abs(n.z)>0.8 { up=vec3f(1,0,0); }
    let y=normalize(select(cross(n,up),tangent,dot(tangent,tangent)>0.00001));
    let x=cross(y,n);
    let xy=rim(i);
    let last=select(i>=8u,i==17u,i>=16u);
    let side=select(0.0,1.0,i<16u);
    let anchor=select(a,b,last);
    let p=anchor.xyz+(x*xy.x+y*(xy.y*abs(width.w)))*anchor.w*side;
    var c=tint.rgb;
    var outward=select(-n,n,last);
    if width.w>0.0 {
        let normal=normalize(x*(xy.x*width.w)+y*xy.y);
        if i<16u { outward=normal; }
        let light=0.56+0.38*dot(normal,vec3f(0.34,-0.31,0.86));
        let facing=max(dot(normal,normalize(camera.eye.xyz-p)),0.0);
        let edge=pow(1.0-min(1.0,facing),3.0)*side;
        c=c*light + edge*(0.66*c+0.19);
    } else if fade<0. {
        // Signed distance across an emissive beam or active editor edge.
        outward=vec3f(xy.x*side,0.,0.);
    } else {
        // Narrow dark rim keeps the timing lines legible on bright stone.
        c=mix(c,c*0.085,side*(1.-smoothstep(0.0,0.68,abs(xy.y))));
    }
    let gaze=camera.eye.xyz-p;
    return Point(camera.clip*vec4f(p,1.0),vec4f(select(c,tint.rgb,fade>0.),tint.w),gaze,outward,fade);
}
@fragment fn fs(v:Point)->@location(0) vec4f {
    if v.fade<0. {
        let d=abs(v.normal.x);
        let core=1.-smoothstep(0.25,0.41,d);
        let glow=0.36*(1.-smoothstep(0.2,1.,d));
        let alpha=v.color.a*mix(glow,1.,core);
        if alpha<=0.004 { discard; }
        return vec4f(v.color.rgb,alpha);
    }
    return v.color;
}

// Reverse-Z comparison with the opaque world remains enabled. None of
// these fragments write depth. Screen-space noise is stable across frames.
@fragment fn fs_ghost(v: Point) -> @location(0) vec4f {
    let d=length(v.gaze);
    let inner=select(5.,v.fade*0.5,v.fade>=100.);
    let coverage=smoothstep(inner,max(v.fade,6.),d);
    let noise=fract(52.982 * fract(dot(floor(v.clip.xy),vec2f(0.06711056,0.00583715))));
    if coverage<=noise { discard; }
    let n=normalize(v.normal);
    let facing=clamp(abs(dot(n,v.gaze/max(d,0.01))),0.,1.);
    let fresnel=pow(1.-facing,2.4);
    let diffuse=0.73+0.27*dot(n,vec3f(0.34,-0.31,0.86));
    let color=mix(v.color.rgb*diffuse,v.color.rgb*1.6+0.27,fresnel);
    return vec4f(color, min(0.92,v.color.a*(0.78+1.55*fresnel)));
}
