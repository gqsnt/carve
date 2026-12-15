struct Camera {
    clip: mat4x4f,
    eye: vec4f,
    sun: vec4f,
}
@group(0) @binding(0) var<uniform> camera: Camera;

struct Point {
    @builtin(position) clip: vec4f,
    @location(0) color: vec4f,
}

// Same ring used for the calves, shoes, visor and every course edge.
const rim = array<vec2f,8>(
    vec2f(1,0),vec2f(0.707107,0.707107),vec2f(0,1),vec2f(-0.707107,0.707107),
    vec2f(-1,0),vec2f(-0.707107,-0.707107),vec2f(0,-1),vec2f(0.707107,-0.707107)
);

@vertex fn vs(@location(0) a:vec4f, @location(1) b:vec4f,
              @location(2) width:vec4f, @location(3) tint:vec4f,
              @builtin(vertex_index) i:u32) -> Point {
    let n=normalize(b.xyz-a.xyz);
    let tangent=cross(n,width.xyz);
    var up=vec3f(0,0,1);
    if abs(n.z)>0.8 { up=vec3f(1,0,0); }
    let y=normalize(select(cross(n,up),tangent,dot(tangent,tangent)>0.00001));
    let x=cross(y,n);
    let xy=rim[i%8u];
    let last=select(i>=8u,i==17u,i>=16u);
    let side=select(0.0,1.0,i<16u);
    let anchor=select(a,b,last);
    let p=anchor.xyz+(x*xy.x+y*(xy.y*abs(width.w)))*anchor.w*side;
    var c=tint.rgb;
    if width.w>0.0 {
        let normal=normalize(x*(xy.x*width.w)+y*xy.y);
        let light=0.56+0.38*dot(normal,vec3f(0.34,-0.31,0.86));
        let facing=max(dot(normal,normalize(camera.eye.xyz-p)),0.0);
        let edge=pow(1.0-min(1.0,facing),3.0)*side;
        c=c*light + edge*(0.66*c+0.19);
    } else {
        // Narrow dark rim keeps the timing lines legible on bright stone.
        c=mix(c,c*0.085,side*(1.-smoothstep(0.0,0.68,abs(xy.y))));
    }
    return Point(camera.clip*vec4f(p,1.0),vec4f(c,tint.w));
}
@fragment fn fs(v:Point)->@location(0) vec4f { return v.color; }
