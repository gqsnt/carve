@group(0) @binding(0) var glyphs:texture_2d<f32>;
@group(0) @binding(1) var edge:sampler;
@group(0) @binding(3) var coast:texture_2d<f32>;
@group(0) @binding(2) var<uniform> screen:vec4f;

struct Varying {
    @builtin(position) clip:vec4f,
    @location(0) uv:vec2f,
    @location(1) local:vec2f,
    @location(2) @interpolate(flat) shape:vec4f,
    @location(3) @interpolate(flat) color:vec4f,
}

@vertex
fn vs(@builtin(vertex_index) vertex:u32,@location(0) rect:vec4f,@location(1) uv:vec4f,
    @location(2) style:vec4f,@location(3) rgba:vec4f)->Varying{
    let corners=array<vec2f,6>(vec2f(0,0),vec2f(1,0),vec2f(1,1),vec2f(0,0),vec2f(1,1),vec2f(0,1));
    let corner=corners[vertex];
    let border=select(1.,0.,style.x<0.);
    let local=(2.*corner-1.)*(0.5*rect.zw+border);
    let slant=select(0.,style.y,style.x < 0.);
    let xy=rect.xy+vec2f(local.x*style.z-local.y*(style.w+slant),local.x*style.w+local.y*style.z);
    var o: Varying;
    o.clip=vec4f(xy*screen.xy+vec2f(-1,1),0.,1.);
    o.uv=uv.xy+uv.zw*corner;
    o.local=local;
    o.shape=vec4f(0.5*rect.zw,style.xy);
    o.color=vec4f(select(rgba.rgb/12.92,pow((rgba.rgb+0.055)/1.055,vec3f(2.4)),rgba.rgb>vec3f(0.04045)),rgba.a);
    return o;
}

@fragment
fn fs(i:Varying)->@location(0) vec4f{
    if i.shape.z< -1.5 {
        let sky=textureSampleLevel(coast,edge,i.uv,0.).rgb;
        return vec4f(mix(sky,i.color.rgb,i.color.a),1.);
    }
    var a=i.color.a;
    if i.shape.z<0. {
        a*=textureSampleLevel(glyphs,edge,i.uv,0.).x;
    }else{
        let d=abs(i.local)-i.shape.xy+i.shape.z;
        let dist=length(max(d,vec2f(0.)))+min(max(d.x,d.y),0.)-i.shape.z;
        let sd=select(dist,abs(dist+0.5*i.shape.w)-0.5*i.shape.w,i.shape.w>0.);
        a*=clamp(0.5-sd,0.,1.);
    }
    return vec4f(i.color.rgb,a);
}
