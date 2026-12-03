#include "UnrealizerMoverAudio.h"

#include "Components/AudioComponent.h"
#include "Components/SceneComponent.h"
#include "Misc/App.h"
#include "Sound/SoundWave.h"

AUnrealizerMoverAudio::AUnrealizerMoverAudio()
{
    SetRootComponent(CreateDefaultSubobject<USceneComponent>(TEXT("Root")));
    StartAudio = CreateDefaultSubobject<UAudioComponent>(TEXT("StartAudio"));
    TravelAudio = CreateDefaultSubobject<UAudioComponent>(TEXT("TravelAudio"));
    ArrivalAudio = CreateDefaultSubobject<UAudioComponent>(TEXT("ArrivalAudio"));
    for (UAudioComponent* Component : {StartAudio.Get(), TravelAudio.Get(), ArrivalAudio.Get()})
    {
        Component->SetupAttachment(GetRootComponent());
        Component->SetAutoActivate(false);
        Component->bStopWhenOwnerDestroyed = true;
    }

    PrimaryActorTick.bCanEverTick = true;
    PrimaryActorTick.bStartWithTickEnabled = false;
}

void AUnrealizerMoverAudio::BeginPlay()
{
    Super::BeginPlay();
    if (IsValid(Mover) && !Cues.IsEmpty() && !IsNetMode(NM_DedicatedServer) && FApp::CanEverRenderAudio())
    {
        // Sample after the mover has applied this frame's displacement.
        AddTickPrerequisiteActor(Mover);
        PreviousLocation = Mover->GetActorLocation();
        TravelDirection = TravelDirection.GetSafeNormal();
        SetActorTickEnabled(!TravelDirection.IsNearlyZero());
    }
}

void AUnrealizerMoverAudio::Tick(float DeltaSeconds)
{
    Super::Tick(DeltaSeconds);
    if (!IsValid(Mover))
    {
        Destroy();
        return;
    }

    const FVector Location = Mover->GetActorLocation();
    const double Progress = FVector::DotProduct(Location - PreviousLocation, TravelDirection);
    PreviousLocation = Location;
    const int32 NextDirection = FMath::IsNearlyZero(Progress) ? 0 : FMath::Sign(Progress);
    if (NextDirection == Direction)
    {
        return;
    }

    TravelAudio->Stop();
    if (NextDirection == 0)
    {
        PlayCue(*ArrivalAudio, Direction > 0 ? TEXT("out_end") : TEXT("back_end"));
    }
    else
    {
        PlayCue(*StartAudio, NextDirection > 0 ? TEXT("out_start") : TEXT("back_start"));
        PlayCue(*TravelAudio, NextDirection > 0 ? TEXT("out_travel") : TEXT("back_travel"));
    }
    Direction = NextDirection;
}

void AUnrealizerMoverAudio::PlayCue(UAudioComponent& Component, FName Name)
{
    if (const FUnrealizerMoverCue* Cue = Cues.Find(Name); Cue && Cue->Wave)
    {
        Component.SetSound(Cue->Wave);
        Component.bAllowSpatialization = Cue->Attenuation.bSpatialize || Cue->Attenuation.bAttenuate
            || Cue->Attenuation.bAttenuateWithLPF;
        Component.AdjustAttenuation(Cue->Attenuation);
        Component.VolumeModulationMin = Cue->Volume.X;
        Component.VolumeModulationMax = Cue->Volume.Y;
        Component.PitchModulationMin = Cue->Pitch.X;
        Component.PitchModulationMax = Cue->Pitch.Y;
        Component.Play();
    }
}
