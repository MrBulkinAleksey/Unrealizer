#include "UnrealizerContactPainVolume.h"

#include "TimerManager.h"

void AUnrealizerContactPainVolume::ActorEnteredVolume(AActor* Other)
{
    APhysicsVolume::ActorEnteredVolume(Other);
}

void AUnrealizerContactPainVolume::NotifyActorBeginOverlap(AActor* Other)
{
    Super::NotifyActorBeginOverlap(Other);
    if (!HasAuthority() || !IsValid(Other) || !Other->CanBeDamaged())
    {
        return;
    }

    if (bPainCausing && bEntryPain)
    {
        CausePainTo(Other);
    }
    if (!GetWorldTimerManager().IsTimerActive(TimerHandle_PainTimer))
    {
        GetWorldTimerManager().SetTimer(TimerHandle_PainTimer, this,
            &AUnrealizerContactPainVolume::PainTimer, PainInterval, true);
    }
}

void AUnrealizerContactPainVolume::PainTimer()
{
    TSet<AActor*> OverlappingActors;
    GetOverlappingActors(OverlappingActors);
    if (OverlappingActors.IsEmpty())
    {
        GetWorldTimerManager().ClearTimer(TimerHandle_PainTimer);
        return;
    }
    if (bPainCausing)
    {
        for (AActor* Other : OverlappingActors)
        {
            if (IsValid(Other) && Other->CanBeDamaged())
            {
                CausePainTo(Other);
            }
        }
    }
}
