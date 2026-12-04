#pragma once

#include "GameFramework/PainCausingVolume.h"
#include "UnrealizerContactPainVolume.generated.h"

/** Damage follows brush contact independently of the active water physics volume. */
UCLASS()
class UNREALIZERKISMET_API AUnrealizerContactPainVolume : public APainCausingVolume
{
    GENERATED_BODY()

protected:
    virtual void ActorEnteredVolume(AActor* Other) override;
    virtual void NotifyActorBeginOverlap(AActor* Other) override;
    virtual void PainTimer() override;
};
