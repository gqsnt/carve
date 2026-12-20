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

fn linear(c:vec3f)->vec3f {
    return select(c/12.92,pow((c+0.055)/1.055,vec3f(2.4)),c>vec3f(0.04045));
}

@vertex
fn vs(@builtin(vertex_index) vertex:u32,@location(0) rect:vec4f,@location(1) uv:vec4f,
    @location(2) style:vec4f,@location(3) rgba:vec4f)->Varying{
    // Two triangles, without a dynamically indexed local array (wgpu#7696).
    let right=vertex==1u || vertex==2u || vertex==4u;
    let bottom=vertex==2u || vertex>=4u;
    let corner=vec2f(f32(right),f32(bottom));
    let border=select(1.,0.,style.x<0.);
    let local=(2.*corner-1.)*(0.5*rect.zw+border);
    let xy=rect.xy+vec2f(local.x*style.z-local.y*style.w,local.x*style.w+local.y*style.z);
    let clip=vec4f(xy*screen.xy+vec2f(-1,1),0.,1.);
    var shape=vec4f(0.5*rect.zw,style.xy);
    let color=vec4f(linear(rgba.rgb),rgba.a);
    var tex=uv.xy+uv.zw*corner;
    // Glyphs use style.y for fractional right padding. Adjust the
    // sampling extent with the quad so the glyph itself never stretches.
    if style.x == -1. || style.x == -3. {
        tex.x+=uv.z*corner.x*style.y;
    }
    // The 0.94 baked core alone gives coral only 4.28:1 on white.
    if style.x == -3. {
        let y=dot(color.rgb,vec3f(0.2126,0.7152,0.0722));
        let y_bg=dot(linear(vec3f(5.,8.,13.)/255.),vec3f(0.2126,0.7152,0.0722));
        let required=(1.05-(y+0.05)/4.6)/(1.-y_bg);
        shape.w=max(1.,required*(255./240.));
    }
    return Varying(clip,tex,local,shape,color);
}

@fragment
fn fs(i:Varying)->@location(0) vec4f{
    if i.shape.z == -4. {
        let edge_distance=i.shape.xy-abs(i.local);
        let fade=smoothstep(0.,min(i.shape.xy.y,32.),min(edge_distance.x,edge_distance.y));
        return vec4f(i.color.rgb,i.color.a*fade);
    }
    if i.shape.z == -3. {
        let rg=textureSampleLevel(glyphs,edge,i.uv,0.).rg;
        let under=(1.-rg.r)*min(1.,rg.g*i.shape.w);
        let alpha=rg.r+under;
        let rgb=i.color.rgb*rg.r+linear(vec3f(5.,8.,13.)/255.)*under;
        // Straight-alpha output. Fading the composite once preserves the edge.
        return vec4f(rgb/max(alpha,0.00001),alpha*i.color.a);
    }
    if i.shape.z == -2. {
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
