#pragma once
// Isolate the staged CS-mode duck overrides on top of shared PlayerMove.
// No parkour mechanics or slide triggers participate in these test scenes.
#define VEC_HULL_MIN VEC_HULL_MIN_SCALED(nullptr)
#define VEC_DUCK_HULL_MIN VEC_DUCK_HULL_MIN_SCALED(nullptr)
#define VEC_HULL_MAX VEC_HULL_MAX_SCALED(nullptr)
#define VEC_DUCK_HULL_MAX VEC_DUCK_HULL_MAX_SCALED(nullptr)
enum { GAMEMODE_AHOP, GAMEMODE_PARKOUR, GAMEMODE_CONC };
struct Mode {
    virtual float GetViewScale()=0;
};
struct CGameModeBase:Mode {
    #include "view.inc"
    float GetJumpFactor();
};
inline CGameModeBase mode;
struct Modes {
    bool IsTF2BasedMode()const{return false;}
    bool IsCSBasedMode()const{return true;}
    bool GameModeIs(int)const{return false;}
    CGameModeBase* GetGameMode(){return &mode;}
};
inline Modes modes,*g_pGameModeSystem=&modes;

inline bool axial_rebound=false;
struct CMomentumGameMovement final:CGameMovement {
    using BaseClass=CGameMovement;
    struct Extra {
        bool m_bIsPowerSliding=false, m_CurrentSlideTrigger=false;
    } extra, *m_pPlayer=&extra;
    void CheckPowerSlide(){}
    void UTIL_TraceHull(Vector a, Vector b, Vector lo, Vector hi, unsigned mask,
                        Player*, int group, trace_t* out){
        TryTouchGround(a,b,lo,hi,mask,group,*out);
    }
    // A separate experiment supplies the measured CS:S outgoing speed
    // on AXIAL planes, after the SDK computes the tangential motion. The
    // first run leaves this off and exercises plain shared ClipVelocity.
    int ClipVelocity(Vector& in, Vector& normal, Vector& out, float bounce, float redirect) override {
        const int flags=BaseClass::ClipVelocity(in,normal,out,bounce,redirect);
        if(axial_rebound) {
            assert(bounce==1.f && redirect==0.f);
            assert(fabs(normal.x)+fabs(normal.y)+fabs(normal.z)==1.f);
            for(int i=0;i<3;i++) if(normal[i]) out[i]=normal[i]*0.03125f;
        }
        return flags;
    }
    void HandleDuckingSpeedCrop() override;
    bool CanUnduck() override;
    void FinishUnDuck() override;
    void FinishDuck() override;
};
#include "mom.inc"
