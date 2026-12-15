#include "shim.hpp"
#include <iomanip>
#include <iostream>
#include <initializer_list>
#include <limits>
#include "movement.inc"
#ifdef CARVE_MOM_BODY
#include "body.hpp"
using Reference = CMomentumGameMovement;
#else
using Reference = CGameMovement;
#endif

// Independent analytic test fixtures. Each solid is an intersection of
// halfspaces. The world is unbounded, so no artificial outer walls participate.
static bool crossing = false;
struct Wall { Vector n; float limit; };

void CGameMovement::TryTouchGround(Vector a,Vector b,Vector low,Vector high,
                                   unsigned,int,trace_t& tr) {
    tr={};
    tr.endpos=b;
    const Vector extent=(high-low)*0.5f;
    const Vector center=(high+low)*0.5f;
    auto volume=[&](std::initializer_list<Wall> faces,int contents=1) {
        float entry=-std::numeric_limits<float>::infinity(), leave=1;
        bool inside=true, stays=true;
        Vector hit;
        for(const auto& [n,dist] : faces) {
            float support=dist+Vector(fabs(n.x),fabs(n.y),fabs(n.z)).Dot(extent);
            float s=(a+center).Dot(n)-support;
            float e=(b+center).Dot(n)-support;
            if (s>=0) {
                inside=false;
                if (crossing) { if (e>0 || e>=s) return; }
                else if (e>=DIST_EPSILON || e>=s) return;
                float t=(s-float(DIST_EPSILON))/(s-e);
                if (t>entry) {entry=t;hit=n;}
            } else if (e>=0) {
                leave=std::min(leave,(s+float(DIST_EPSILON))/(s-e));
            }
            stays&=e<0;
        }
        if(entry>leave) return;
        if(inside) {
            tr.startsolid=true;
            if(!stays) return;
            tr.allsolid=true;
            entry=0;
        }
        if(entry<tr.fraction) {
            tr.fraction=std::max(0.f,entry);
            tr.endpos=a+(b-a)*tr.fraction;
            tr.plane.normal=hit;
            tr.m_pEnt=&world;
            tr.contents=contents;
        }
    };
    if(scenario==1) volume({{{-0.8f,0,0.6f},0}});
    if(scenario==0 || scenario==2 || scenario==4 || scenario==7)
        volume({{{0,0,1},0}});
    if(scenario==2) volume({{{-1,0,0},0},{{0,0,1},16}});
    if(scenario==4) volume({{{0,0,-1},-60}});
    if(scenario==5) {
        volume({{{-1,0,0},-64}});
        volume({{{0,-1,0},-64}});
    }
    if(scenario==7) volume({{{-1,0,0},-32}},CONTENTS_LADDER|CONTENTS_SOLID);
}

std::istream& operator>>(std::istream& s,Vector& v){ return s>>v.x>>v.y>>v.z; }
std::ostream& operator<<(std::ostream& s,Vector v){ return s<<v.x<<' '<<v.y<<' '<<v.z; }

int main(int argc, char **argv) {
    for(int i=1;i<argc;i++) {
        const std::string option(argv[i]);
        if(option=="--crossing") crossing=true;
#ifdef CARVE_MOM_BODY
        else if(option=="--axial") axial_rebound=true;
#endif
        else return 1;
    }
    std::ios::sync_with_stdio(false);
    std::cin.tie(nullptr);
    std::cout<<std::setprecision(std::numeric_limits<float>::max_digits10);
    int id;
    while(std::cin>>id) {
        Reference g;
        auto& m=g.command;
        auto& p=g.person;
        int ground;
        if(!(std::cin>>g.scenario>>globals.frametime>>sv_accelerate.n>>sv_airaccelerate.n
             >>sv_stopspeed.n>>sv_maxvelocity.n>>sv_noclipspeed.n>>m.m_flMaxSpeed>>p.surface.game.jumpFactor
             >>m.origin>>m.m_vecVelocity>>p.base>>p.grav>>p.m_surfaceFriction>>ground
             >>p.m_Local.m_bDucked>>p.m_Local.m_bDucking>>p.m_Local.m_flDucktime>>p.eye.z
             >>m.m_nOldButtons>>m.m_nButtons>>m.m_vecViewAngles.x>>m.m_vecViewAngles.y
             >>m.m_flForwardMove>>m.m_flSideMove>>m.m_flUpMove)) return 2;
#ifdef CARVE_MOM_BODY
        // Discard the input jump scalar. Let the independent game mode set
        // the impulse by normalizing the SDK's optimized jump multiply.
        p.surface.game.jumpFactor=mode.GetJumpFactor()/268.3281572999747f;
#endif
        if(ground) p.ground=&world;
        if(p.m_Local.m_bDucked) p.flags=FL_DUCKING;
        if(g.scenario==8) p.move=MOVETYPE_NOCLIP;
        m.m_flClientMaxSpeed=m.m_flMaxSpeed;
        m.m_vecAngles=m.m_vecViewAngles;
        g.PlayerMove();
        std::cout<<id<<' '<<m.origin<<' '<<m.m_vecVelocity<<' '<<(p.ground!=nullptr)
            <<' '<<p.m_Local.m_bDucked<<' '<<p.m_Local.m_bDucking
            <<' '<<p.m_Local.m_flDucktime<<' '<<p.eye.z<<' '<<p.m_surfaceFriction
            <<' '<<g.jumped<<' '<<p.water<<' '<<(p.move==MOVETYPE_LADDER)<<'\n';
    }
    return std::cin.eof()?0:3;
}
