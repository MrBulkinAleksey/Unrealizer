#include "UnrealizerAmbientSound.h"

#include "Components/AudioComponent.h"
#include "Engine/World.h"
#include "Misc/App.h"
#include "Sound/SoundWave.h"

AUnrealizerAmbientSound::AUnrealizerAmbientSound()
{
    GetAudioComponent()->SetAutoActivate(false);
}

void AUnrealizerAmbientSound::BeginPlay()
{
    Super::BeginPlay();
    if (bStartOnBeginPlay && !Slots.IsEmpty() && !IsNetMode(NM_DedicatedServer) && FApp::CanEverRenderAudio())
    {
        UAudioComponent* Component = GetAudioComponent();
        Component->OnAudioPlayStateChangedNative.AddUObject(this, &AUnrealizerAmbientSound::OnPlayStateChanged);
        QueueNext();
    }
}

void AUnrealizerAmbientSound::EndPlay(const EEndPlayReason::Type EndPlayReason)
{
    GetWorldTimerManager().ClearTimer(NextSoundTimer);
    UAudioComponent* Component = GetAudioComponent();
    Component->OnAudioPlayStateChangedNative.RemoveAll(this);
    Component->Stop();
    Super::EndPlay(EndPlayReason);
}

void AUnrealizerAmbientSound::OnPlayStateChanged(const UAudioComponent*, EAudioComponentPlayState State)
{
    if (State == EAudioComponentPlayState::Stopped)
    {
        QueueNext();
    }
}

void AUnrealizerAmbientSound::QueueNext()
{
    const double Delay = FMath::FRandRange(DelaySeconds.X, DelaySeconds.Y);
    GetWorldTimerManager().SetTimer(NextSoundTimer, this, &AUnrealizerAmbientSound::PlayNext,
        FMath::Max(0.05, Delay), false);
}

void AUnrealizerAmbientSound::PlayNext()
{
    float TotalWeight = 0.0f;
    for (const FUnrealizerAmbientSlot& Slot : Slots)
    {
        if (Slot.Wave && Slot.Weight > 0.0f)
        {
            TotalWeight += Slot.Weight;
        }
    }

    float Choice = FMath::FRand() * TotalWeight;
    for (const FUnrealizerAmbientSlot& Slot : Slots)
    {
        if (!Slot.Wave || Slot.Weight <= 0.0f)
        {
            continue;
        }
        Choice -= Slot.Weight;
        if (Choice <= 0.0f)
        {
            UAudioComponent* Component = GetAudioComponent();
            Component->SetSound(Slot.Wave);
            Component->SetVolumeMultiplier(Slot.Volume);
            Component->SetPitchMultiplier(Slot.Pitch);
            Component->Play();
            if (!Component->IsPlaying())
            {
                QueueNext();
            }
            return;
        }
    }
}
